//! Native Win32 input driver, multi-monitor enumeration, dedicated high-priority
//! `WH_KEYBOARD_LL` + `WH_MOUSE_LL` + `WM_INPUT` (`RIDEV_INPUTSINK`) capture thread,
//! lock-free fail-open safety watchdog, and DWM click-through overlay helpers.

use crate::config::TriggerStyle;
use crate::edge::MonitorRect;
use crate::protocol::MouseBtn;
use std::collections::HashSet;
use std::sync::atomic::{
    AtomicBool, AtomicIsize, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering,
};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// Tracks the Win32 `HWND` of the interactive edge `DropPortal` so popup styling never marks it click-through.
pub static DROP_PORTAL_HWND: AtomicIsize = AtomicIsize::new(0);
/// Tracks the Win32 `HWND` of the floating `LiveDragGhost` card for 120–240 Hz `SetWindowPos` cursor tracking.
pub static LIVE_DRAG_GHOST_HWND: AtomicIsize = AtomicIsize::new(0);

/// Offset (physical px) for `LiveDragGhost` so Windows 11's native `SHDoDragDrop` folder icon & `"Copy to"` badge stay 100% unobstructed right at the cursor tip.
pub const LIVE_GHOST_OFFSET_X: i32 = 22;
pub const LIVE_GHOST_OFFSET_Y: i32 = 48;

/// Magic `dwExtraInfo` stamp on every `SendInput` emitted by WinGlide so neither our
/// low-level hooks nor our `WM_INPUT` Raw Input sink ever re-captures injected input.
pub const INJECTED_MARK: usize = 0x5747_4C44; // "WGLD"

/// Monotonic millisecond clock shared by the lock-free hook safety fence.
pub fn monotonic_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Lock-free state read directly inside the Win32 low-level hook callbacks.
/// Never blocks, never locks a mutex: if `heartbeat_ms` ages past 1,800 ms,
/// `is_redirecting_live()` immediately returns `false` and restores local control.
pub struct CaptureControl {
    pub redirecting: AtomicBool,
    pub paused: AtomicBool,
    pub has_active_peers: AtomicBool,
    pub heartbeat_ms: AtomicU64,
    pub shortcut_enabled: AtomicBool,
    pub trigger_vk: AtomicU16,
    pub trigger_style: AtomicU8, // 0 = DoubleTap, 1 = Hold
    pub double_tap_ms: AtomicU32,
    pub held_buttons_mask: AtomicU8,
    /// Live empirical calibration gain (`1000` = `1.000×`) matching this PC's exact OS cursor speed (including Logitech G HUB / DPI).
    pub calibrated_gain_x1000: AtomicU32,
    /// This PC plays a peer's shared sound: volume keys stay here even while driving the peer.
    pub plays_peer_speaker: AtomicBool,
    /// This PC's sound plays on a peer's speaker: volume keys pressed here go to that peer.
    pub streams_speaker_to_peer: AtomicBool,
}

impl Default for CaptureControl {
    fn default() -> Self {
        Self {
            redirecting: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            has_active_peers: AtomicBool::new(false),
            heartbeat_ms: AtomicU64::new(monotonic_ms()),
            shortcut_enabled: AtomicBool::new(true),
            trigger_vk: AtomicU16::new(0xA3),
            trigger_style: AtomicU8::new(0),
            double_tap_ms: AtomicU32::new(300),
            held_buttons_mask: AtomicU8::new(0),
            calibrated_gain_x1000: AtomicU32::new(1000),
            plays_peer_speaker: AtomicBool::new(false),
            streams_speaker_to_peer: AtomicBool::new(false),
        }
    }
}

impl CaptureControl {
    pub fn touch_heartbeat(&self) {
        self.heartbeat_ms.store(monotonic_ms(), Ordering::Relaxed);
    }

    pub fn set_redirecting(&self, active: bool) {
        if active {
            self.touch_heartbeat();
        }
        self.redirecting.store(active, Ordering::SeqCst);
    }

    #[inline]
    pub fn is_redirecting_live(&self) -> bool {
        if !self.redirecting.load(Ordering::Relaxed) || self.paused.load(Ordering::Relaxed) {
            return false;
        }
        let age = monotonic_ms().saturating_sub(self.heartbeat_ms.load(Ordering::Relaxed));
        if age > 1800 {
            self.redirecting.store(false, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn apply_trigger_config(
        &self,
        enabled: bool,
        vk: u16,
        style: TriggerStyle,
        double_tap_ms: u32,
    ) {
        self.shortcut_enabled.store(enabled, Ordering::Relaxed);
        self.trigger_vk.store(vk, Ordering::Relaxed);
        self.trigger_style.store(
            match style {
                TriggerStyle::DoubleTap => 0,
                TriggerStyle::Hold => 1,
            },
            Ordering::Relaxed,
        );
        self.double_tap_ms.store(double_tap_ms, Ordering::Relaxed);
    }
}

#[derive(Clone, Debug)]
pub enum CapturedEvent {
    RawDelta {
        dx: i32,
        dy: i32,
    },
    Key {
        vk: u16,
        scan: u16,
        extended: bool,
        down: bool,
    },
    MouseButton {
        button: MouseBtn,
        down: bool,
    },
    LocalLeftButton {
        down: bool,
        x: i32,
        y: i32,
    },
    MouseWheel {
        horizontal: bool,
        delta: i32,
    },
    /// A volume key pressed here while this PC's sound plays on a peer's speaker.
    SpeakerVolumeKey {
        vk: u16,
        scan: u16,
        extended: bool,
        down: bool,
    },
    TriggerToggle,
    TriggerHold(bool),
    PanicHome,
}

/// Abstract OS input/display interface so production uses real Win32 APIs while
/// automated tests run 3-laptop meshes in memory without moving the user's cursor.
pub trait InputDriver: Send + Sync {
    fn monitors(&self) -> Vec<MonitorRect>;
    fn cursor_pos(&self) -> (i32, i32);
    /// `None` when the OS refuses to report the cursor (e.g. `GetCursorPos` while the secure
    /// desktop holds input), so callers never mistake a failure for the real `(0, 0)` corner.
    fn try_cursor_pos(&self) -> Option<(i32, i32)> {
        Some(self.cursor_pos())
    }
    fn cursor_dpi(&self) -> u32 {
        96
    }
    fn set_cursor_pos(&self, x: i32, y: i32);
    fn is_fullscreen_active(&self, monitors: &[MonitorRect]) -> bool;
    fn inject_key(&self, vk: u16, scan: u16, extended: bool, down: bool);
    fn inject_mouse_move(&self, dx: i32, dy: i32);
    fn inject_mouse_button(&self, button: MouseBtn, down: bool);
    fn inject_mouse_wheel(&self, horizontal: bool, delta: i32);
    fn release_all_injected(&self);
}

// =========================================================================
// VirtualDriver (deterministic in-memory driver for unit/integration tests)
// =========================================================================

#[derive(Default)]
struct VirtualState {
    monitors: Vec<MonitorRect>,
    cursor: (i32, i32),
    keys_down: HashSet<u16>,
    buttons_down: HashSet<MouseBtn>,
    pub key_log: Vec<(u16, bool)>,
}

pub struct VirtualDriver {
    inner: Mutex<VirtualState>,
}

impl VirtualDriver {
    pub fn new(monitors: Vec<MonitorRect>, start_pos: (i32, i32)) -> Self {
        Self {
            inner: Mutex::new(VirtualState {
                monitors,
                cursor: start_pos,
                keys_down: HashSet::new(),
                buttons_down: HashSet::new(),
                key_log: Vec::new(),
            }),
        }
    }

    #[cfg(test)]
    pub fn recorded_keys(&self) -> Vec<(u16, bool)> {
        self.inner.lock().unwrap().key_log.clone()
    }
}

impl InputDriver for VirtualDriver {
    fn monitors(&self) -> Vec<MonitorRect> {
        self.inner.lock().unwrap().monitors.clone()
    }

    fn cursor_pos(&self) -> (i32, i32) {
        self.inner.lock().unwrap().cursor
    }

    fn set_cursor_pos(&self, x: i32, y: i32) {
        let mut st = self.inner.lock().unwrap();
        if st.monitors.iter().any(|m| m.contains(x, y)) {
            st.cursor = (x, y);
        } else {
            let bounds = MonitorRect::union(&st.monitors);
            st.cursor = (
                x.clamp(bounds.x, bounds.right()),
                y.clamp(bounds.y, bounds.bottom()),
            );
        }
    }

    fn is_fullscreen_active(&self, _monitors: &[MonitorRect]) -> bool {
        false
    }

    fn inject_key(&self, vk: u16, _scan: u16, _extended: bool, down: bool) {
        let mut st = self.inner.lock().unwrap();
        if down {
            st.keys_down.insert(vk);
        } else {
            st.keys_down.remove(&vk);
        }
        st.key_log.push((vk, down));
    }

    fn inject_mouse_move(&self, dx: i32, dy: i32) {
        let mut st = self.inner.lock().unwrap();
        st.cursor = crate::edge::step_cursor_across_monitors(&st.monitors, st.cursor, dx, dy);
    }

    fn inject_mouse_button(&self, button: MouseBtn, down: bool) {
        let mut st = self.inner.lock().unwrap();
        if down {
            st.buttons_down.insert(button);
        } else {
            st.buttons_down.remove(&button);
        }
    }

    fn inject_mouse_wheel(&self, _horizontal: bool, _delta: i32) {}

    fn release_all_injected(&self) {
        let mut st = self.inner.lock().unwrap();
        let held: Vec<u16> = st.keys_down.drain().collect();
        for vk in held {
            st.key_log.push((vk, false));
        }
        st.buttons_down.clear();
    }
}

// =========================================================================
// Win32Driver (Production Windows driver)
// =========================================================================

#[derive(Default)]
struct HeldInjected {
    keys: HashSet<(u16, u16, bool)>,
    buttons: HashSet<MouseBtn>,
}

struct CachedDesktopGeom {
    monitors: Vec<MonitorRect>,
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
    refreshed_at: Option<Instant>,
}

impl Default for CachedDesktopGeom {
    fn default() -> Self {
        Self {
            monitors: Vec::new(),
            vx: 0,
            vy: 0,
            vw: 1920,
            vh: 1080,
            refreshed_at: None,
        }
    }
}

#[derive(Default)]
pub struct Win32Driver {
    held: Mutex<HeldInjected>,
    geom: Mutex<CachedDesktopGeom>,
}

impl Win32Driver {
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(windows)]
impl InputDriver for Win32Driver {
    fn monitors(&self) -> Vec<MonitorRect> {
        enumerate_monitors_win32()
    }

    fn cursor_pos(&self) -> (i32, i32) {
        self.try_cursor_pos().unwrap_or((0, 0))
    }

    fn try_cursor_pos(&self) -> Option<(i32, i32)> {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            (GetCursorPos(&mut pt) != 0).then_some((pt.x, pt.y))
        }
    }

    fn cursor_dpi(&self) -> u32 {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
        use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut pt);
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            if !hmon.is_null() {
                let mut dpi_x: u32 = 96;
                let mut dpi_y: u32 = 96;
                if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0 {
                    return dpi_x.clamp(72, 480);
                }
            }
            96
        }
    }

    fn set_cursor_pos(&self, x: i32, y: i32) {
        use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;
        unsafe {
            let _ = SetCursorPos(x, y);
        }
    }

    fn is_fullscreen_active(&self, monitors: &[MonitorRect]) -> bool {
        is_foreground_fullscreen_win32(monitors)
    }

    fn inject_key(&self, vk: u16, scan: u16, extended: bool, down: bool) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
        };
        {
            let mut held = self.held.lock().unwrap();
            if down {
                held.keys.insert((vk, scan, extended));
            } else {
                held.keys.retain(|&(k, _, _)| k != vk);
            }
        }
        let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: INJECTED_MARK,
                },
            },
        };
        send_inputs(std::slice::from_ref(&input));
    }

    fn inject_mouse_move(&self, dx: i32, dy: i32) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE,
            MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN,
        };
        if dx == 0 && dy == 0 {
            return;
        }
        let cur = self.cursor_pos();
        let (next, vx, vy, vw, vh) = {
            let mut g = self.geom.lock().unwrap();
            let stale = g
                .refreshed_at
                .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(1500));
            if stale || g.monitors.is_empty() {
                g.monitors = enumerate_monitors_win32();
                unsafe {
                    g.vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                    g.vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                    g.vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
                    g.vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
                }
                g.refreshed_at = Some(Instant::now());
            }
            let target = crate::edge::step_cursor_across_monitors(&g.monitors, cur, dx, dy);
            (target, g.vx, g.vy, g.vw, g.vh)
        };
        // Inject exact pixel coordinate via `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`
        // (center-of-pixel `+ 32768` rounding) so the driven laptop NEVER applies its own
        // `Enhance Pointer Precision` burst-acceleration or default sensitivity on top of ours!
        let abs_x = (((next.0 - vx) as i64 * 65536 + 32768) / (vw as i64)).clamp(0, 65535) as i32;
        let abs_y = (((next.1 - vy) as i64 * 65536 + 32768) / (vh as i64)).clamp(0, 65535) as i32;

        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: abs_x,
                    dy: abs_y,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dwExtraInfo: INJECTED_MARK,
                },
            },
        };
        send_inputs(std::slice::from_ref(&input));
    }

    fn inject_mouse_button(&self, button: MouseBtn, down: bool) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
            MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN,
            MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
        };
        {
            let mut held = self.held.lock().unwrap();
            if down {
                held.buttons.insert(button);
            } else {
                held.buttons.remove(&button);
            }
        }
        let (flags, data) = match (button, down) {
            (MouseBtn::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0u32),
            (MouseBtn::Left, false) => (MOUSEEVENTF_LEFTUP, 0u32),
            (MouseBtn::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0u32),
            (MouseBtn::Right, false) => (MOUSEEVENTF_RIGHTUP, 0u32),
            (MouseBtn::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0u32),
            (MouseBtn::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0u32),
            (MouseBtn::Back, true) => (MOUSEEVENTF_XDOWN, 1u32),
            (MouseBtn::Back, false) => (MOUSEEVENTF_XUP, 1u32),
            (MouseBtn::Forward, true) => (MOUSEEVENTF_XDOWN, 2u32),
            (MouseBtn::Forward, false) => (MOUSEEVENTF_XUP, 2u32),
        };
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: INJECTED_MARK,
                },
            },
        };
        send_inputs(std::slice::from_ref(&input));
    }

    fn inject_mouse_wheel(&self, horizontal: bool, delta: i32) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_WHEEL, MOUSEINPUT,
        };
        if delta == 0 {
            return;
        }
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: delta as u32,
                    dwFlags: if horizontal {
                        MOUSEEVENTF_HWHEEL
                    } else {
                        MOUSEEVENTF_WHEEL
                    },
                    time: 0,
                    dwExtraInfo: INJECTED_MARK,
                },
            },
        };
        send_inputs(std::slice::from_ref(&input));
    }

    fn release_all_injected(&self) {
        let (keys, buttons) = {
            let mut held = self.held.lock().unwrap();
            let k: Vec<(u16, u16, bool)> = held.keys.drain().collect();
            let b: Vec<MouseBtn> = held.buttons.drain().collect();
            (k, b)
        };
        for btn in buttons {
            self.inject_mouse_button(btn, false);
        }
        for (vk, scan, ext) in keys {
            self.inject_key(vk, scan, ext, false);
        }
    }
}

/// `SendInput` that logs once per episode when Windows refuses injected input, which it does
/// while the secure desktop (UAC prompt, lock screen, Ctrl+Alt+Del) holds the screen.
#[cfg(windows)]
fn send_inputs(inputs: &[windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT]) -> bool {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, SendInput};
    static REFUSED: AtomicBool = AtomicBool::new(false);
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    let ok = sent as usize == inputs.len();
    if ok {
        REFUSED.store(false, Ordering::Relaxed);
    } else if !REFUSED.swap(true, Ordering::Relaxed) {
        let err = unsafe { GetLastError() };
        crate::secure_input::app_log(format!(
            "Windows refused injected input (error {err}): a UAC prompt, the lock screen or \
             Ctrl+Alt+Del has the screen. Install the Admin Input Helper in System & Logs so \
             the other laptop can control it."
        ));
    }
    ok
}

#[cfg(not(windows))]
impl InputDriver for Win32Driver {
    fn monitors(&self) -> Vec<MonitorRect> {
        vec![MonitorRect::primary_fallback()]
    }
    fn cursor_pos(&self) -> (i32, i32) {
        (0, 0)
    }
    fn set_cursor_pos(&self, _x: i32, _y: i32) {}
    fn is_fullscreen_active(&self, _monitors: &[MonitorRect]) -> bool {
        false
    }
    fn inject_key(&self, _vk: u16, _scan: u16, _extended: bool, _down: bool) {}
    fn inject_mouse_move(&self, _dx: i32, _dy: i32) {}
    fn inject_mouse_button(&self, _button: MouseBtn, _down: bool) {}
    fn inject_mouse_wheel(&self, _horizontal: bool, _delta: i32) {}
    fn release_all_injected(&self) {}
}

#[cfg(windows)]
pub fn enable_per_monitor_dpi_awareness() {
    use windows_sys::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[cfg(not(windows))]
pub fn enable_per_monitor_dpi_awareness() {}

#[cfg(windows)]
pub fn elevate_input_thread_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    };
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}

#[cfg(not(windows))]
pub fn elevate_input_thread_priority() {}

#[cfg(windows)]
pub fn enumerate_monitors_win32() -> Vec<MonitorRect> {
    use windows_sys::Win32::Foundation::{LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };

    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rc: *mut RECT,
        data: LPARAM,
    ) -> i32 {
        unsafe {
            let list = &mut *(data as *mut Vec<(bool, MonitorRect)>);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut info) != 0 {
                let r = info.rcMonitor;
                let rect = MonitorRect {
                    x: r.left,
                    y: r.top,
                    width: (r.right - r.left).max(1),
                    height: (r.bottom - r.top).max(1),
                };
                list.push(((info.dwFlags & 1) != 0, rect));
            }
            1
        }
    }

    let mut raw: Vec<(bool, MonitorRect)> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(enum_proc),
            &mut raw as *mut Vec<(bool, MonitorRect)> as LPARAM,
        );
    }
    // Deterministic order: Primary Display #1 first, then left-to-right, top-to-bottom.
    raw.sort_by_key(|(primary, r)| (!*primary, r.x, r.y));
    let mut out: Vec<MonitorRect> = raw.into_iter().map(|(_, r)| r).collect();
    if out.is_empty() {
        out.push(MonitorRect::primary_fallback());
    }
    out
}

#[cfg(windows)]
fn is_foreground_fullscreen_win32(monitors: &[MonitorRect]) -> bool {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
    };
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == std::process::id() {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
        if n > 0 {
            let name = String::from_utf16_lossy(&cls[..n as usize]);
            if matches!(name.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") {
                return false;
            }
        }
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut rc) == 0 {
            return false;
        }
        monitors.iter().any(|m| {
            rc.left <= m.x
                && rc.top <= m.y
                && rc.right >= m.x + m.width
                && rc.bottom >= m.y + m.height
        })
    }
}

// =========================================================================
// Dedicated High-Priority Win32 Capture Thread (Hooks + Raw Input)
// =========================================================================

#[cfg(windows)]
struct HookContext {
    ctl: Arc<CaptureControl>,
    tx: Sender<CapturedEvent>,
    trigger_down: AtomicBool,
    trigger_last_tap_ms: AtomicU64,
    swallow_trigger_up: AtomicBool,
    /// Sends each key's release wherever its press went, so no key stays held on either PC.
    keys: crate::key_router::KeyRouter,
}

#[cfg(windows)]
static HOOK_CTX: OnceLock<HookContext> = OnceLock::new();

#[cfg(windows)]
pub fn start_win32_capture_thread(
    ctl: Arc<CaptureControl>,
    tx: Sender<CapturedEvent>,
) -> Result<(), String> {
    use std::ptr::null_mut;
    use std::sync::mpsc;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    };
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
        RIDEV_INPUTSINK, RIM_TYPEMOUSE, RegisterRawInputDevices,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_END, VK_HOME, VK_MENU,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HC_ACTION,
        HWND_MESSAGE, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, LLMHF_INJECTED, MSG,
        MSLLHOOKSTRUCT, RegisterClassW, SPI_GETMOUSE, SPI_GETMOUSESPEED, SetWindowsHookExW,
        SystemParametersInfoW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
        WM_INPUT, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
        WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN,
        WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW,
    };

    struct LocalBallisticsState {
        mouse_sens: i32,
        epp_enabled: bool,
        local_dpi: u32,
        monitors: Vec<MonitorRect>,
        last_cfg_at: Option<Instant>,
        last_dpi_at: Option<Instant>,
        last_raw_at: Option<Instant>,
        last_cursor_pt: (i32, i32),
        prev_hook_pt: Option<(i32, i32, Instant)>,
        calib_valid: bool,
        calib_os_px_acc: f64,
        calib_pred_px_acc: f64,
        calib_gain: f64,
        was_redirecting: bool,
        rem_x: f64,
        rem_y: f64,
    }

    impl LocalBallisticsState {
        fn new() -> Self {
            Self {
                mouse_sens: 10,
                epp_enabled: true,
                local_dpi: 96,
                monitors: Vec::new(),
                last_cfg_at: None,
                last_dpi_at: None,
                last_raw_at: None,
                last_cursor_pt: (0, 0),
                prev_hook_pt: None,
                calib_valid: false,
                calib_os_px_acc: 0.0,
                calib_pred_px_acc: 0.0,
                calib_gain: 1.0,
                was_redirecting: false,
                rem_x: 0.0,
                rem_y: 0.0,
            }
        }

        fn maybe_refresh(&mut self, now: Instant) {
            if self
                .last_cfg_at
                .is_none_or(|t| now.duration_since(t) >= std::time::Duration::from_millis(2500))
            {
                self.last_cfg_at = Some(now);
                unsafe {
                    let mut speed: i32 = 10;
                    if SystemParametersInfoW(
                        SPI_GETMOUSESPEED,
                        0,
                        &mut speed as *mut i32 as *mut _,
                        0,
                    ) != 0
                    {
                        self.mouse_sens = speed.clamp(1, 20);
                    }
                    let mut mouse_params = [0i32; 3];
                    if SystemParametersInfoW(
                        SPI_GETMOUSE,
                        0,
                        mouse_params.as_mut_ptr() as *mut _,
                        0,
                    ) != 0
                    {
                        self.epp_enabled = mouse_params[2] != 0;
                    }
                }
                self.monitors = enumerate_monitors_win32();
            }
            if self
                .last_dpi_at
                .is_none_or(|t| now.duration_since(t) >= std::time::Duration::from_millis(450))
            {
                self.last_dpi_at = Some(now);
                self.local_dpi =
                    monitor_dpi_at(self.last_cursor_pt.0, self.last_cursor_pt.1).clamp(72, 480);
            }
        }

        fn record_local_os_move(&mut self, x: i32, y: i32, now: Instant) {
            self.last_cursor_pt = (x, y);
            self.maybe_refresh(now);
            let is_interior = |px: i32, py: i32, mons: &[MonitorRect]| {
                mons.iter().any(|m| {
                    px >= m.x + 24
                        && px <= m.right() - 24
                        && py >= m.y + 24
                        && py <= m.bottom() - 24
                })
            };
            if let Some((px, py, pat)) = self.prev_hook_pt {
                let dt = now.duration_since(pat);
                if dt <= std::time::Duration::from_millis(65)
                    && is_interior(px, py, &self.monitors)
                    && is_interior(x, y, &self.monitors)
                {
                    let os_d = ((x - px) as f64).hypot((y - py) as f64);
                    if (0.5..=260.0).contains(&os_d) {
                        self.calib_os_px_acc += os_d;
                        self.calib_valid = true;
                    } else {
                        self.calib_os_px_acc = 0.0;
                        self.calib_pred_px_acc = 0.0;
                        self.calib_valid = false;
                    }
                } else {
                    self.calib_os_px_acc = 0.0;
                    self.calib_pred_px_acc = 0.0;
                    self.calib_valid = false;
                }
            }
            self.prev_hook_pt = Some((x, y, now));
        }

        fn transform_raw_delta(
            &mut self,
            raw_dx: i32,
            raw_dy: i32,
            redirecting: bool,
            ctl: &CaptureControl,
        ) -> (i32, i32) {
            const LINEAR_SENS: [f64; 21] = [
                1.0,
                1.0 / 32.0,
                1.0 / 16.0,
                1.0 / 8.0,
                2.0 / 8.0,
                3.0 / 8.0,
                4.0 / 8.0,
                5.0 / 8.0,
                6.0 / 8.0,
                7.0 / 8.0,
                1.0,
                1.25,
                1.5,
                1.75,
                2.0,
                2.25,
                2.5,
                2.75,
                3.0,
                3.25,
                3.5,
            ];
            const X_KNOTS: [f64; 5] = [0.0, 0.430, 1.250, 3.860, 40.000];
            const Y_KNOTS: [f64; 5] = [0.0, 1.070, 4.141, 18.984, 443.750];

            let now = Instant::now();
            self.maybe_refresh(now);
            if redirecting != self.was_redirecting {
                self.was_redirecting = redirecting;
                self.rem_x = 0.0;
                self.rem_y = 0.0;
                self.calib_os_px_acc = 0.0;
                self.calib_pred_px_acc = 0.0;
                self.calib_valid = false;
            }

            let dt_s = self
                .last_raw_at
                .map(|t| now.duration_since(t).as_secs_f64().clamp(0.0004, 0.040))
                .unwrap_or(0.001);
            self.last_raw_at = Some(now);

            let raw_mag = (raw_dx as f64).hypot(raw_dy as f64);
            if raw_mag < 1e-9 {
                return (0, 0);
            }

            let base_px_mag = if !self.epp_enabled {
                raw_mag * LINEAR_SENS[self.mouse_sens.clamp(1, 20) as usize]
            } else {
                let v = (raw_mag / dt_s) / 400.0;
                let y = if v <= X_KNOTS[1] {
                    (Y_KNOTS[1] / X_KNOTS[1]) * v
                } else if v <= X_KNOTS[2] {
                    Y_KNOTS[1] + ((Y_KNOTS[2] - Y_KNOTS[1]) / (X_KNOTS[2] - X_KNOTS[1])) * (v - X_KNOTS[1])
                } else if v <= X_KNOTS[3] {
                    Y_KNOTS[2] + ((Y_KNOTS[3] - Y_KNOTS[2]) / (X_KNOTS[3] - X_KNOTS[2])) * (v - X_KNOTS[2])
                } else {
                    Y_KNOTS[3] + ((Y_KNOTS[4] - Y_KNOTS[3]) / (X_KNOTS[4] - X_KNOTS[3])) * (v - X_KNOTS[3])
                };
                let curve_gain = (y / v.max(1e-6)) / 3.5;
                let sens_scale = self.mouse_sens as f64 / 10.0;
                let dpi_scale = self.local_dpi as f64 / 96.0;
                raw_mag * curve_gain * sens_scale * dpi_scale
            };

            if !redirecting && self.calib_valid {
                self.calib_pred_px_acc += base_px_mag;
                if self.calib_pred_px_acc >= 200.0 && self.calib_os_px_acc >= 30.0 {
                    let obs = (self.calib_os_px_acc / self.calib_pred_px_acc).clamp(0.20, 3.50);
                    self.calib_gain = 0.72 * self.calib_gain + 0.28 * obs;
                    ctl.calibrated_gain_x1000
                        .store((self.calib_gain * 1000.0).round() as u32, Ordering::Relaxed);
                    self.calib_os_px_acc = 0.0;
                    self.calib_pred_px_acc = 0.0;
                }
            }

            let final_px_mag = base_px_mag * self.calib_gain;
            let fx = (raw_dx as f64 / raw_mag) * final_px_mag + self.rem_x;
            let fy = (raw_dy as f64 / raw_mag) * final_px_mag + self.rem_y;
            let out_dx = fx.trunc() as i32;
            let out_dy = fy.trunc() as i32;
            self.rem_x = fx - out_dx as f64;
            self.rem_y = fy - out_dy as f64;
            (out_dx, out_dy)
        }
    }

    thread_local! {
        static BALLISTICS: std::cell::RefCell<LocalBallisticsState> =
            std::cell::RefCell::new(LocalBallisticsState::new());
    }

    let _ = HOOK_CTX.set(HookContext {
        ctl,
        tx,
        trigger_down: AtomicBool::new(false),
        trigger_last_tap_ms: AtomicU64::new(0),
        swallow_trigger_up: AtomicBool::new(false),
        keys: crate::key_router::KeyRouter::new(),
    });

    unsafe extern "system" fn raw_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            if msg == WM_INPUT
                && let Some(ctx) = HOOK_CTX.get()
            {
                let mut size: u32 = std::mem::size_of::<RAWINPUT>() as u32;
                let mut raw: RAWINPUT = std::mem::zeroed();
                let copied = GetRawInputData(
                    lparam as HRAWINPUT,
                    RID_INPUT,
                    &mut raw as *mut _ as *mut _,
                    &mut size,
                    std::mem::size_of::<RAWINPUTHEADER>() as u32,
                );
                if copied != u32::MAX && raw.header.dwType == RIM_TYPEMOUSE {
                    let mouse = raw.data.mouse;
                    let is_abs = (mouse.usFlags & 0x01) != 0;
                    let is_ours = mouse.ulExtraInformation as usize == INJECTED_MARK;
                    let dx = mouse.lLastX;
                    let dy = mouse.lLastY;
                    let redirecting = ctx.ctl.is_redirecting_live();
                    let active = redirecting || ctx.ctl.has_active_peers.load(Ordering::Relaxed);
                    if !is_abs
                        && !is_ours
                        && (dx != 0 || dy != 0)
                        && active
                        && !ctx.ctl.paused.load(Ordering::Relaxed)
                    {
                        let (bdx, bdy) = BALLISTICS.with(|b| {
                            b.borrow_mut()
                                .transform_raw_delta(dx, dy, redirecting, &ctx.ctl)
                        });
                        if bdx != 0 || bdy != 0 {
                            let _ = ctx.tx.send(CapturedEvent::RawDelta { dx: bdx, dy: bdy });
                        }
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }

    unsafe extern "system" fn keyboard_hook_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            if code != HC_ACTION as i32 {
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            let Some(ctx) = HOOK_CTX.get() else {
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            };
            let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
            if (kb.flags & LLKHF_INJECTED) != 0 && kb.dwExtraInfo == INJECTED_MARK {
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }

            let msg = wparam as u32;
            let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            if !down && !up {
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }

            let vk = kb.vkCode as u16;
            let scan = kb.scanCode as u16;
            let extended = (kb.flags & LLKHF_EXTENDED) != 0;

            // Fail-safe local panic rescue: Ctrl + Alt + Home or Ctrl + Alt + End
            if down && (vk == VK_HOME || vk == VK_END) {
                let ctrl = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
                let alt = (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0;
                if ctrl && alt {
                    ctx.ctl.set_redirecting(false);
                    let _ = ctx.tx.send(CapturedEvent::PanicHome);
                    return 1;
                }
            }

            let redirecting = ctx.ctl.is_redirecting_live();

            // Trigger key handling (Double-Tap or Hold, default Right Ctrl)
            if ctx.ctl.shortcut_enabled.load(Ordering::Relaxed)
                && !ctx.ctl.paused.load(Ordering::Relaxed)
                && vk == ctx.ctl.trigger_vk.load(Ordering::Relaxed)
            {
                let style = ctx.ctl.trigger_style.load(Ordering::Relaxed);
                if style == 1 {
                    // Hold mode
                    let was = ctx.trigger_down.swap(down, Ordering::Relaxed);
                    if down != was {
                        let _ = ctx.tx.send(CapturedEvent::TriggerHold(down));
                    }
                    return 1;
                } else {
                    // Double-tap mode
                    let was_down = ctx.trigger_down.swap(down, Ordering::Relaxed);
                    if down && !was_down {
                        let now = monotonic_ms();
                        let prev = ctx.trigger_last_tap_ms.swap(now, Ordering::Relaxed);
                        let win_ms = ctx.ctl.double_tap_ms.load(Ordering::Relaxed) as u64;
                        if prev > 0 && now.saturating_sub(prev) <= win_ms {
                            ctx.trigger_last_tap_ms.store(0, Ordering::Relaxed);
                            ctx.swallow_trigger_up.store(true, Ordering::Relaxed);
                            let _ = ctx.tx.send(CapturedEvent::TriggerToggle);
                            return 1;
                        }
                    } else if up && ctx.swallow_trigger_up.swap(false, Ordering::Relaxed) {
                        return 1;
                    }
                    if redirecting {
                        // Swallowed while driving the peer, except the release of a press
                        // this PC already saw: without it Right Ctrl stays held here.
                        if up && ctx.keys.route(vk, false, true).to_local() {
                            return CallNextHookEx(null_mut(), code, wparam, lparam);
                        }
                        return 1;
                    }
                }
            }

            // Volume keys act on the shared speaker you are hearing, wherever the cursor is.
            let redirecting = match crate::key_router::volume_key_target(
                vk,
                ctx.ctl.plays_peer_speaker.load(Ordering::Relaxed),
                ctx.ctl.streams_speaker_to_peer.load(Ordering::Relaxed),
            ) {
                crate::key_router::VolumeKeyTarget::SpeakerPeer => {
                    let _ = ctx.tx.send(CapturedEvent::SpeakerVolumeKey {
                        vk,
                        scan,
                        extended,
                        down,
                    });
                    return 1;
                }
                crate::key_router::VolumeKeyTarget::ThisPc => false,
                crate::key_router::VolumeKeyTarget::AsUsual => redirecting,
            };

            let route = ctx.keys.route(vk, down, redirecting);
            if route.to_remote() {
                let _ = ctx.tx.send(CapturedEvent::Key {
                    vk,
                    scan,
                    extended,
                    down,
                });
            }
            if route.to_local() {
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            1
        }
    }

    unsafe extern "system" fn mouse_hook_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            if code != HC_ACTION as i32 {
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            let Some(ctx) = HOOK_CTX.get() else {
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            };
            let ms = &*(lparam as *const MSLLHOOKSTRUCT);
            let msg = wparam as u32;
            if (ms.flags & LLMHF_INJECTED) != 0
                && (msg == WM_MOUSEMOVE || ms.dwExtraInfo == INJECTED_MARK)
            {
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }

            // Track physical mouse buttons so drag-protection knows when a drag is active.
            let btn_event: Option<(MouseBtn, bool, u8)> = match msg {
                WM_LBUTTONDOWN => Some((MouseBtn::Left, true, 1 << 0)),
                WM_LBUTTONUP => Some((MouseBtn::Left, false, 1 << 0)),
                WM_RBUTTONDOWN => Some((MouseBtn::Right, true, 1 << 1)),
                WM_RBUTTONUP => Some((MouseBtn::Right, false, 1 << 1)),
                WM_MBUTTONDOWN => Some((MouseBtn::Middle, true, 1 << 2)),
                WM_MBUTTONUP => Some((MouseBtn::Middle, false, 1 << 2)),
                WM_XBUTTONDOWN | WM_XBUTTONUP => {
                    let down = msg == WM_XBUTTONDOWN;
                    let hi = ((ms.mouseData >> 16) & 0xFFFF) as u16;
                    match hi {
                        1 => Some((MouseBtn::Back, down, 1 << 3)),
                        2 => Some((MouseBtn::Forward, down, 1 << 4)),
                        _ => None,
                    }
                }
                _ => None,
            };

            if let Some((_, down, bit)) = btn_event {
                if down {
                    ctx.ctl.held_buttons_mask.fetch_or(bit, Ordering::Relaxed);
                } else {
                    ctx.ctl.held_buttons_mask.fetch_and(!bit, Ordering::Relaxed);
                }
            }

            if !ctx.ctl.is_redirecting_live() {
                if msg == WM_MOUSEMOVE {
                    BALLISTICS.with(|b| {
                        b.borrow_mut()
                            .record_local_os_move(ms.pt.x, ms.pt.y, Instant::now());
                    });
                } else if matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONUP)
                    && ctx.ctl.has_active_peers.load(Ordering::Relaxed)
                    && !ctx.ctl.paused.load(Ordering::Relaxed)
                {
                    let _ = ctx.tx.send(CapturedEvent::LocalLeftButton {
                        down: msg == WM_LBUTTONDOWN,
                        x: ms.pt.x,
                        y: ms.pt.y,
                    });
                }
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }

            if msg == WM_MOUSEMOVE {
                // Swallow local cursor travel while redirecting (WM_INPUT supplies true relative deltas).
                return 1;
            }
            if let Some((button, down, _)) = btn_event {
                let _ = ctx.tx.send(CapturedEvent::MouseButton { button, down });
                return 1;
            }
            if msg == WM_MOUSEWHEEL || msg == WM_MOUSEHWHEEL {
                let raw_hi = ((ms.mouseData >> 16) & 0xFFFF) as i16 as i32;
                let _ = ctx.tx.send(CapturedEvent::MouseWheel {
                    horizontal: msg == WM_MOUSEHWHEEL,
                    delta: raw_hi,
                });
                return 1;
            }

            CallNextHookEx(null_mut(), code, wparam, lparam)
        }
    }

    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("winglide-hooks".into())
        .spawn(move || unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);

            let class_name: Vec<u16> = "WinGlideRawInputSink\0".encode_utf16().collect();
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(raw_wnd_proc);
            wc.lpszClassName = class_name.as_ptr();
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if hwnd.is_null() {
                let _ = ready_tx.send(Err("Failed to create RawInput message window".into()));
                return;
            }

            let rid = RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x02,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: hwnd,
            };
            if RegisterRawInputDevices(&rid, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32) == 0
            {
                let _ = ready_tx.send(Err("Failed to register Win32 RawInput mouse sink".into()));
                return;
            }

            let hk_kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), null_mut(), 0);
            let hk_ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), null_mut(), 0);
            if hk_kb.is_null() || hk_ms.is_null() {
                if !hk_kb.is_null() {
                    UnhookWindowsHookEx(hk_kb);
                }
                if !hk_ms.is_null() {
                    UnhookWindowsHookEx(hk_ms);
                }
                let _ = ready_tx.send(Err("Failed to install Win32 low-level hooks".into()));
                return;
            }

            let _ = ready_tx.send(Ok(()));

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            UnhookWindowsHookEx(hk_kb);
            UnhookWindowsHookEx(hk_ms);
        })
        .map_err(|e| format!("Failed to spawn hook thread: {e}"))?;

    ready_rx
        .recv()
        .unwrap_or_else(|_| Err("Hook thread exited before initialization".into()))
}

#[cfg(not(windows))]
pub fn start_win32_capture_thread(
    _ctl: Arc<CaptureControl>,
    _tx: Sender<CapturedEvent>,
) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
pub fn monitor_dpi_at(x: i32, y: i32) -> u32 {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_null() {
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0 {
                return dpi_x.clamp(72, 480);
            }
        }
        96
    }
}

#[cfg(not(windows))]
pub fn monitor_dpi_at(_x: i32, _y: i32) -> u32 {
    96
}

#[cfg(windows)]
pub fn list_process_tool_hwnds() -> Vec<isize> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetClassNameW, GetWindowLongPtrW, GetWindowThreadProcessId,
        IsWindowVisible, WS_EX_TOOLWINDOW,
    };

    unsafe extern "system" fn enum_cb(hwnd: HWND, data: LPARAM) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) != 0 {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid == std::process::id() {
                    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                    if (ex & WS_EX_TOOLWINDOW) != 0 {
                        let mut cls = [0u16; 32];
                        let n = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
                        let name = if n > 0 {
                            String::from_utf16_lossy(&cls[..n as usize])
                        } else {
                            String::new()
                        };
                        if name != "WinGlideOleDragPad" {
                            let out = &mut *(data as *mut Vec<isize>);
                            out.push(hwnd as isize);
                        }
                    }
                }
            }
            1
        }
    }

    let mut list: Vec<isize> = Vec::new();
    unsafe {
        EnumWindows(Some(enum_cb), &mut list as *mut Vec<isize> as LPARAM);
    }
    list
}

#[cfg(not(windows))]
pub fn list_process_tool_hwnds() -> Vec<isize> {
    Vec::new()
}

pub fn find_new_tool_hwnd(before: &[isize]) -> Option<isize> {
    list_process_tool_hwnds()
        .into_iter()
        .find(|h| !before.contains(h))
}

#[derive(Clone, Copy)]
struct PopupConfigOp {
    hwnd_raw: isize,
    interactive: bool,
    rounded: bool,
    phys_rect: Option<(i32, i32, Option<(i32, i32)>)>,
}

fn pending_popup_ops() -> &'static Mutex<Vec<PopupConfigOp>> {
    static Q: OnceLock<Mutex<Vec<PopupConfigOp>>> = OnceLock::new();
    Q.get_or_init(|| Mutex::new(Vec::new()))
}

/// Queue popup window styling / positioning so it runs OUTSIDE GPUI's `cx.update` borrow.
/// Calling `SetWindowPos` synchronously on the UI thread while `AppCell` is mutably borrowed
/// re-enters GPUI's `WndProc` via `KiUserCallbackDispatcher` and causes a `BorrowMutError` crash!
#[cfg(windows)]
pub fn configure_popup_hwnd(
    hwnd_raw: isize,
    interactive: bool,
    rounded: bool,
    phys_rect: Option<(i32, i32, Option<(i32, i32)>)>,
) {
    if hwnd_raw == 0 {
        return;
    }
    if let Ok(mut q) = pending_popup_ops().lock() {
        q.retain(|op| op.hwnd_raw != hwnd_raw);
        q.push(PopupConfigOp {
            hwnd_raw,
            interactive,
            rounded,
            phys_rect,
        });
    }
}

/// Apply all queued popup `HWND` operations on the UI thread AFTER GPUI's `AppCell` borrow has ended.
#[cfg(windows)]
pub fn flush_pending_popup_hwnds() {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GWL_STYLE, GetWindowLongPtrW, HWND_TOPMOST, IsWindow, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    };

    let ops: Vec<PopupConfigOp> = pending_popup_ops()
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default();
    if ops.is_empty() {
        return;
    }

    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWCP_ROUND: u32 = 2;
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
    const WS_POPUP_VISIBLE: isize = (0x8000_0000u32 | 0x1000_0000u32) as isize;

    for op in ops {
        unsafe {
            let hwnd = op.hwnd_raw as HWND;
            if IsWindow(hwnd) == 0 {
                continue;
            }
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            SetWindowLongPtrW(hwnd, GWL_STYLE, WS_POPUP_VISIBLE);
            let new_ex = if op.interactive {
                (ex & !WS_EX_TRANSPARENT) | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW
            } else {
                ex | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
            };
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex as isize);

            let no_border = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &no_border as *const u32 as *const c_void,
                4,
            );
            let corner = if op.rounded {
                DWMWCP_ROUND
            } else {
                DWMWCP_DONOTROUND
            };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const u32 as *const c_void,
                4,
            );

            let (px_x, px_y, px_w, px_h, flags) = match op.phys_rect {
                Some((x, y, Some((w, h)))) => (
                    x,
                    y,
                    w.max(1),
                    h.max(1),
                    SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                ),
                Some((x, y, None)) => (
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                ),
                None => (
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                ),
            };
            SetWindowPos(hwnd, HWND_TOPMOST, px_x, px_y, px_w, px_h, flags);
        }
    }
}

#[cfg(not(windows))]
pub fn flush_pending_popup_hwnds() {}

#[cfg(not(windows))]
pub fn configure_popup_hwnd(
    _hwnd_raw: isize,
    _interactive: bool,
    _rounded: bool,
    _phys_rect: Option<(i32, i32, Option<(i32, i32)>)>,
) {
}

/// Inject a `WM_LBUTTONDOWN` or `WM_LBUTTONUP` stamped with `INJECTED_MARK` so `mouse_hook_proc` ignores it.
#[cfg(windows)]
pub fn send_injected_left_button(down: bool) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT,
        SendInput,
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: if down {
                    MOUSEEVENTF_LEFTDOWN
                } else {
                    MOUSEEVENTF_LEFTUP
                },
                time: 0,
                dwExtraInfo: INJECTED_MARK,
            },
        },
    };
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(not(windows))]
pub fn send_injected_left_button(_down: bool) {}

/// Inject `VK_ESCAPE` down + up stamped with `INJECTED_MARK` to cleanly abort an OLE `SHDoDragDrop` loop.
#[cfg(windows)]
pub fn send_injected_escape() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    };
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0x1B,
                    wScan: 0x01,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: INJECTED_MARK,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0x1B,
                    wScan: 0x01,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: INJECTED_MARK,
                },
            },
        },
    ];
    unsafe {
        SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(not(windows))]
pub fn send_injected_escape() {}

/// Reposition the floating `LiveDragGhost` card directly from the high-priority input thread in `< 5 µs`
/// (`SWP_ASYNCWINDOWPOS` avoids blocking on the UI thread's message loop while staying pixel-exact on any DPI).
#[cfg(windows)]
pub fn move_live_drag_ghost(phys_x: i32, phys_y: i32) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };
    let h = LIVE_DRAG_GHOST_HWND.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = SetWindowPos(
                h as HWND,
                std::ptr::null_mut(),
                phys_x,
                phys_y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
            );
        }
    }
}

#[cfg(not(windows))]
pub fn move_live_drag_ghost(_phys_x: i32, _phys_y: i32) {}

/// Strip Windows 11 DWM border ring on frameless `WindowKind::PopUp` overlay windows and make them
/// click-through (`WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_NOACTIVATE`) + topmost so edge glow
/// never intercepts clicks or steals keyboard focus (while preserving interactive `DROP_PORTAL_HWND`).
#[cfg(windows)]
pub fn style_click_through_popups() {
    let portal_h = DROP_PORTAL_HWND.load(Ordering::Relaxed);
    let ghost_h = LIVE_DRAG_GHOST_HWND.load(Ordering::Relaxed);
    for h in list_process_tool_hwnds() {
        if h == portal_h && portal_h != 0 {
            configure_popup_hwnd(h, true, true, None);
        } else if h == ghost_h && ghost_h != 0 {
            configure_popup_hwnd(h, false, true, None);
        } else {
            configure_popup_hwnd(h, false, false, None);
        }
    }
}

#[cfg(not(windows))]
pub fn style_click_through_popups() {}
