//! Admin Input Helper: lets the laptop that drives this PC through WinGlide click UAC Yes/No
//! prompts, type at the lock screen and use windows that run as administrator.
//!
//! WinGlide runs at Medium integrity (per-user install, `HKCU\…\Run` autostart). Windows then:
//! * silently drops its `SendInput` into elevated windows (UIPI): Task Manager, regedit, admin
//!   terminals, installers, MMC consoles;
//! * refuses `SendInput`, `SetCursorPos` and `GetCursorPos` while the secure desktop
//!   (`WinSta0\Winlogon`) holds input: UAC prompts, Ctrl+Alt+Del and the lock screen.
//!
//! Only a SYSTEM thread attached to the input desktop can inject there. The optional
//! `WinGlideInput` service (LocalSystem, installed once from System & Logs with one Windows admin
//! prompt) launches `winglide.exe --input-agent` into the active console session with a SYSTEM
//! token. The agent follows the input desktop (`OpenInputDesktop` + `SetThreadDesktop`) and
//! replays the frames this user's WinGlide sends over a local named pipe that only SYSTEM and the
//! signed-in user can open. When the helper is not installed or not reachable, WinGlide injects
//! directly, exactly as before.

use crate::edge::MonitorRect;
use crate::protocol::MouseBtn;
use crate::win_input::InputDriver;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Bump when a frame's meaning changes; an older service then asks to be reinstalled.
pub const PROTO_VERSION: u16 = 1;
pub const FRAME_LEN: usize = 12;
pub const SERVICE_NAME: &str = "WinGlideInput";
pub const SERVICE_DISPLAY_NAME: &str = "WinGlide Input Helper";

const TAG_HELLO: u8 = 0x01;
const TAG_KEY: u8 = 0x02;
const TAG_MOVE: u8 = 0x03;
const TAG_BUTTON: u8 = 0x04;
const TAG_WHEEL: u8 = 0x05;
const TAG_SET_CURSOR: u8 = 0x06;
const TAG_QUERY: u8 = 0x07;
const TAG_RELEASE: u8 = 0x08;
const TAG_REPLY: u8 = 0x81;

/// One input action from WinGlide to the SYSTEM agent: a fixed 12-byte little-endian frame
/// `[tag, flags, u16 word, i32 a, i32 b]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperReq {
    Hello {
        version: u16,
    },
    Key {
        vk: u16,
        scan: u16,
        extended: bool,
        down: bool,
    },
    MoveRel {
        dx: i32,
        dy: i32,
    },
    Button {
        button: MouseBtn,
        down: bool,
    },
    Wheel {
        horizontal: bool,
        delta: i32,
    },
    SetCursor {
        x: i32,
        y: i32,
    },
    QueryCursor,
    ReleaseAll,
}

/// The agent's answer to `Hello` and `QueryCursor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelperReply {
    pub version: u16,
    pub ok: bool,
    pub secure_desktop: bool,
    pub x: i32,
    pub y: i32,
}

fn frame(tag: u8, flags: u8, word: u16, a: i32, b: i32) -> [u8; FRAME_LEN] {
    let mut f = [0u8; FRAME_LEN];
    f[0] = tag;
    f[1] = flags;
    f[2..4].copy_from_slice(&word.to_le_bytes());
    f[4..8].copy_from_slice(&a.to_le_bytes());
    f[8..12].copy_from_slice(&b.to_le_bytes());
    f
}

fn fields(f: &[u8; FRAME_LEN]) -> (u8, u8, u16, i32, i32) {
    (
        f[0],
        f[1],
        u16::from_le_bytes([f[2], f[3]]),
        i32::from_le_bytes([f[4], f[5], f[6], f[7]]),
        i32::from_le_bytes([f[8], f[9], f[10], f[11]]),
    )
}

impl HelperReq {
    pub fn encode(&self) -> [u8; FRAME_LEN] {
        match *self {
            Self::Hello { version } => frame(TAG_HELLO, 0, version, 0, 0),
            Self::Key {
                vk,
                scan,
                extended,
                down,
            } => frame(
                TAG_KEY,
                u8::from(extended) | (u8::from(down) << 1),
                vk,
                i32::from(scan),
                0,
            ),
            Self::MoveRel { dx, dy } => frame(TAG_MOVE, 0, 0, dx, dy),
            Self::Button { button, down } => frame(
                TAG_BUTTON,
                u8::from(down) << 1,
                u16::from(button.to_u8()),
                0,
                0,
            ),
            Self::Wheel { horizontal, delta } => {
                frame(TAG_WHEEL, u8::from(horizontal), 0, delta, 0)
            }
            Self::SetCursor { x, y } => frame(TAG_SET_CURSOR, 0, 0, x, y),
            Self::QueryCursor => frame(TAG_QUERY, 0, 0, 0, 0),
            Self::ReleaseAll => frame(TAG_RELEASE, 0, 0, 0, 0),
        }
    }

    pub fn decode(f: &[u8; FRAME_LEN]) -> Option<Self> {
        let (tag, flags, word, a, b) = fields(f);
        if flags & !0b11 != 0 {
            return None;
        }
        Some(match tag {
            TAG_HELLO => Self::Hello { version: word },
            TAG_KEY => Self::Key {
                vk: word,
                scan: u16::try_from(a).ok()?,
                extended: flags & 1 != 0,
                down: flags & 2 != 0,
            },
            TAG_MOVE => Self::MoveRel { dx: a, dy: b },
            TAG_BUTTON => Self::Button {
                button: MouseBtn::from_u8(u8::try_from(word).ok()?)?,
                down: flags & 2 != 0,
            },
            TAG_WHEEL => Self::Wheel {
                horizontal: flags & 1 != 0,
                delta: a,
            },
            TAG_SET_CURSOR => Self::SetCursor { x: a, y: b },
            TAG_QUERY => Self::QueryCursor,
            TAG_RELEASE => Self::ReleaseAll,
            _ => return None,
        })
    }
}

impl HelperReply {
    pub fn encode(&self) -> [u8; FRAME_LEN] {
        frame(
            TAG_REPLY,
            u8::from(self.ok) | (u8::from(self.secure_desktop) << 1),
            self.version,
            self.x,
            self.y,
        )
    }

    pub fn decode(f: &[u8; FRAME_LEN]) -> Option<Self> {
        let (tag, flags, word, a, b) = fields(f);
        (tag == TAG_REPLY && flags & !0b11 == 0).then_some(Self {
            version: word,
            ok: flags & 1 != 0,
            secure_desktop: flags & 2 != 0,
            x: a,
            y: b,
        })
    }
}

/// Agent side: replay one frame on `driver` (already attached to the input desktop).
pub fn apply_request(
    driver: &dyn InputDriver,
    req: HelperReq,
    secure_desktop: bool,
) -> Option<HelperReply> {
    match req {
        HelperReq::Hello { .. } | HelperReq::QueryCursor => {
            let pos = driver.try_cursor_pos();
            let (x, y) = pos.unwrap_or((0, 0));
            return Some(HelperReply {
                version: PROTO_VERSION,
                ok: pos.is_some(),
                secure_desktop,
                x,
                y,
            });
        }
        HelperReq::Key {
            vk,
            scan,
            extended,
            down,
        } => driver.inject_key(vk, scan, extended, down),
        HelperReq::MoveRel { dx, dy } => driver.inject_mouse_move(dx, dy),
        HelperReq::Button { button, down } => driver.inject_mouse_button(button, down),
        HelperReq::Wheel { horizontal, delta } => driver.inject_mouse_wheel(horizontal, delta),
        HelperReq::SetCursor { x, y } => driver.set_cursor_pos(x, y),
        HelperReq::ReleaseAll => driver.release_all_injected(),
    }
    None
}

pub fn pipe_name(session: u32) -> String {
    format!(r"\\.\pipe\WinGlideInput-{session}")
}

/// Owned by SYSTEM, no inherited entries, open only to SYSTEM and the signed-in user.
pub fn pipe_sddl(user_sid: &str) -> String {
    format!("O:SYD:P(A;;GA;;;SY)(A;;GRGW;;;{user_sid})")
}

/// The service's `binPath`: the protected copy under Program Files, quoted.
pub fn service_command_line(exe: &std::path::Path) -> Result<String, String> {
    let s = exe
        .to_str()
        .ok_or_else(|| "The helper path is not valid Unicode".to_string())?;
    if !exe.is_absolute() || s.contains(['"', '\0', '\r', '\n']) {
        return Err(format!("Refusing unsafe helper path: {s}"));
    }
    Ok(format!("\"{s}\" --input-service"))
}

/// Where `app_log` writes instead of `winglide.log`: the SYSTEM agent points it at
/// `input-helper.log`, so its own refusals stay readable by the user.
static LOG_SINK: std::sync::OnceLock<fn(&str)> = std::sync::OnceLock::new();

/// Append a `[hh:mm:ss]` (UTC) line to this user's `winglide.log`.
pub fn app_log(msg: impl AsRef<str>) {
    if let Some(sink) = LOG_SINK.get() {
        sink(msg.as_ref());
        return;
    }
    crate::config::append_disk_log_in(
        &crate::config::data_dir(),
        &format!("{} {}", clock_stamp(), msg.as_ref()),
    );
}

fn clock_stamp() -> String {
    let secs = crate::config::unix_now() % 86400;
    format!(
        "[{:02}:{:02}:{:02}]",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

// =========================================================================
// RoutedDriver: the app's driver, preferring the helper while it is connected
// =========================================================================

/// The app's end of the helper connection.
pub trait HelperLink: Send + Sync {
    /// True while a SYSTEM agent is connected and accepting frames.
    fn is_connected(&self) -> bool;
    /// Queue a frame without blocking; false when not connected or the queue is full.
    fn try_send(&self, req: HelperReq) -> bool;
    /// The cursor as the agent sees it on the input desktop (short timeout).
    fn query_cursor(&self) -> Option<(i32, i32)>;
}

#[derive(Default)]
struct HeldViaHelper {
    keys: HashMap<u16, (u16, bool)>,
    buttons: HashSet<MouseBtn>,
}

/// Sends input through the Admin Input Helper while it is connected, so it reaches UAC prompts,
/// the lock screen and admin windows; otherwise injects directly as WinGlide always did.
pub struct RoutedDriver<L: HelperLink> {
    direct: Arc<dyn InputDriver>,
    link: L,
    link_was_up: AtomicBool,
    held: Mutex<HeldViaHelper>,
    last_pos: AtomicU64,
}

fn pack(p: (i32, i32)) -> u64 {
    (u64::from(p.0 as u32) << 32) | u64::from(p.1 as u32)
}

fn unpack(v: u64) -> (i32, i32) {
    ((v >> 32) as u32 as i32, v as u32 as i32)
}

impl<L: HelperLink> RoutedDriver<L> {
    pub fn new(direct: Arc<dyn InputDriver>, link: L) -> Self {
        let start = direct.try_cursor_pos().unwrap_or((0, 0));
        Self {
            direct,
            link,
            link_was_up: AtomicBool::new(false),
            held: Mutex::new(HeldViaHelper::default()),
            last_pos: AtomicU64::new(pack(start)),
        }
    }

    /// Whether the helper is usable now. When it has just gone away, release on the direct path
    /// every key and button it was holding, so nothing stays stuck down.
    fn link_up(&self) -> bool {
        let up = self.link.is_connected();
        if self.link_was_up.swap(up, Ordering::SeqCst) && !up {
            let (keys, buttons) = {
                let mut h = self.held.lock().unwrap();
                (
                    h.keys.drain().collect::<Vec<_>>(),
                    h.buttons.drain().collect::<Vec<_>>(),
                )
            };
            for b in buttons {
                self.direct.inject_mouse_button(b, false);
            }
            for (vk, (scan, extended)) in keys {
                self.direct.inject_key(vk, scan, extended, false);
            }
        }
        up
    }

    fn route(&self, req: HelperReq) -> bool {
        self.link_up() && self.link.try_send(req)
    }
}

impl<L: HelperLink> InputDriver for RoutedDriver<L> {
    fn monitors(&self) -> Vec<MonitorRect> {
        self.direct.monitors()
    }

    fn cursor_pos(&self) -> (i32, i32) {
        self.try_cursor_pos()
            .unwrap_or_else(|| unpack(self.last_pos.load(Ordering::Relaxed)))
    }

    fn try_cursor_pos(&self) -> Option<(i32, i32)> {
        let pos = self.direct.try_cursor_pos().or_else(|| {
            if self.link.is_connected() {
                self.link.query_cursor()
            } else {
                None
            }
        })?;
        self.last_pos.store(pack(pos), Ordering::Relaxed);
        Some(pos)
    }

    fn cursor_dpi(&self) -> u32 {
        self.direct.cursor_dpi()
    }

    fn set_cursor_pos(&self, x: i32, y: i32) {
        self.last_pos.store(pack((x, y)), Ordering::Relaxed);
        // Both: the direct call is synchronous where Windows allows it, the helper covers the
        // secure desktop. Same absolute target, so the order does not matter.
        self.direct.set_cursor_pos(x, y);
        let _ = self.route(HelperReq::SetCursor { x, y });
    }

    fn is_fullscreen_active(&self, monitors: &[MonitorRect]) -> bool {
        self.direct.is_fullscreen_active(monitors)
    }

    fn inject_key(&self, vk: u16, scan: u16, extended: bool, down: bool) {
        if self.route(HelperReq::Key {
            vk,
            scan,
            extended,
            down,
        }) {
            let mut h = self.held.lock().unwrap();
            if down {
                h.keys.insert(vk, (scan, extended));
            } else {
                h.keys.remove(&vk);
            }
        } else {
            if !down {
                self.held.lock().unwrap().keys.remove(&vk);
            }
            self.direct.inject_key(vk, scan, extended, down);
        }
    }

    fn inject_mouse_move(&self, dx: i32, dy: i32) {
        if !self.route(HelperReq::MoveRel { dx, dy }) {
            self.direct.inject_mouse_move(dx, dy);
        }
    }

    fn inject_mouse_button(&self, button: MouseBtn, down: bool) {
        if self.route(HelperReq::Button { button, down }) {
            let mut h = self.held.lock().unwrap();
            if down {
                h.buttons.insert(button);
            } else {
                h.buttons.remove(&button);
            }
        } else {
            if !down {
                self.held.lock().unwrap().buttons.remove(&button);
            }
            self.direct.inject_mouse_button(button, down);
        }
    }

    fn inject_mouse_wheel(&self, horizontal: bool, delta: i32) {
        if !self.route(HelperReq::Wheel { horizontal, delta }) {
            self.direct.inject_mouse_wheel(horizontal, delta);
        }
    }

    fn release_all_injected(&self) {
        let _ = self.route(HelperReq::ReleaseAll);
        {
            let mut h = self.held.lock().unwrap();
            h.keys.clear();
            h.buttons.clear();
        }
        self.direct.release_all_injected();
    }
}

/// Service state as Windows reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperStatus {
    NotInstalled,
    Stopped,
    Running,
    Unknown,
}

/// `helper_status()` refreshed at most every 2 s (three SCM calls each), for the UI.
pub fn helper_status_cached() -> HelperStatus {
    static CACHE: Mutex<Option<(std::time::Instant, HelperStatus)>> = Mutex::new(None);
    let mut c = CACHE.lock().unwrap();
    if let Some((at, st)) = *c
        && at.elapsed() < std::time::Duration::from_secs(2)
        && !STATUS_DIRTY.swap(false, Ordering::Relaxed)
    {
        return st;
    }
    let st = helper_status();
    *c = Some((std::time::Instant::now(), st));
    st
}

static STATUS_DIRTY: AtomicBool = AtomicBool::new(false);
static CONNECTED: AtomicBool = AtomicBool::new(false);

/// Force the next `helper_status_cached()` call to re-query SCM immediately.
pub fn invalidate_status_cache() {
    STATUS_DIRTY.store(true, Ordering::Relaxed);
}

/// True if `%ProgramFiles%\WinGlide` exists on disk (even if the service entry was already deleted).
pub fn install_dir_exists() -> bool {
    #[cfg(windows)]
    {
        native::install_dir().is_some_and(|d| d.exists())
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// True while this WinGlide is connected to the SYSTEM agent.
pub fn helper_connected() -> bool {
    CONNECTED.load(Ordering::Relaxed)
}

#[cfg(windows)]
pub use native::{
    PipeLink, helper_status, install_helper, run_agent, run_probe, run_service,
    spawn_elevated_helper_action, uninstall_helper,
};

// =========================================================================
// Windows: client link, SYSTEM agent, service host, install & status
// =========================================================================

#[cfg(windows)]
mod native {
    use super::*;
    use crate::win_input::Win32Driver;
    use std::ffi::{OsString, c_void};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::mem::{ManuallyDrop, size_of, zeroed};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicPtr, AtomicU32};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_CALL_NOT_IMPLEMENTED, ERROR_CANCELLED,
        ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, ERROR_PIPE_CONNECTED,
        ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS,
        GENERIC_ALL, GetLastError, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree, NO_ERROR,
        POINT, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        AdjustTokenPrivileges, DuplicateTokenEx, GetTokenInformation, IsWellKnownSid,
        LookupPrivilegeValueW, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SE_ASSIGNPRIMARYTOKEN_NAME, SE_INCREASE_QUOTA_NAME, SE_PRIVILEGE_ENABLED, SE_TCB_NAME,
        SECURITY_ATTRIBUTES, SecurityImpersonation, SetTokenInformation, TOKEN_ADJUST_PRIVILEGES,
        TOKEN_ALL_ACCESS, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_PRIVILEGES, TOKEN_QUERY,
        TOKEN_USER, TokenPrimary, TokenSessionId, TokenUser, WinLocalSystemSid,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
        GetNamedPipeClientSessionId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows_sys::Win32::System::RemoteDesktop::{
        ProcessIdToSessionId, WTSGetActiveConsoleSessionId, WTSQueryUserToken,
    };
    use windows_sys::Win32::System::Services::{
        ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
        CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
        RegisterServiceCtrlHandlerExW, SC_ACTION, SC_ACTION_RESTART, SC_HANDLE,
        SC_MANAGER_ALL_ACCESS, SC_MANAGER_CONNECT, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
        SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_CONFIG_DESCRIPTION,
        SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN,
        SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONSW,
        SERVICE_NO_CHANGE, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING,
        SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING, SERVICE_STOPPED,
        SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
        StartServiceCtrlDispatcherW, StartServiceW,
    };
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetUserObjectInformationW, HDESK, OpenInputDesktop, SetThreadDesktop,
        UOI_NAME,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessAsUserW, GetCurrentProcess,
        GetCurrentProcessId, GetExitCodeProcess, OpenProcess, OpenProcessToken,
        PROCESS_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW, ResumeThread, STARTUPINFOW, TerminateProcess,
        WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
    };
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_ProgramFiles, IsUserAnAdmin, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC,
        SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    use windows_sys::core::{PCWSTR, PWSTR};

    fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
    }

    unsafe fn from_wide_ptr(p: *const u16) -> String {
        unsafe {
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
        }
    }

    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    struct ScHandle(SC_HANDLE);
    impl Drop for ScHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseServiceHandle(self.0) };
            }
        }
    }

    fn last_error() -> u32 {
        unsafe { GetLastError() }
    }

    /// `%ProgramFiles%\WinGlide`, resolved from the registry-backed known folder (never from an
    /// environment variable the user could point at a folder they can write).
    pub fn install_dir() -> Option<PathBuf> {
        unsafe {
            let mut p: PWSTR = null_mut();
            let hr = SHGetKnownFolderPath(
                &FOLDERID_ProgramFiles,
                KF_FLAG_DEFAULT as u32,
                null_mut(),
                &mut p,
            );
            if p.is_null() {
                return None;
            }
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            let s = OsString::from_wide(std::slice::from_raw_parts(p, len));
            CoTaskMemFree(p as *const c_void);
            (hr == 0).then(|| PathBuf::from(s).join("WinGlide"))
        }
    }

    /// Service and agent log beside the protected binary (only SYSTEM and admins can write there,
    /// so nobody can plant a link for SYSTEM to write through).
    fn helper_log(msg: impl AsRef<str>) {
        let Some(dir) = install_dir() else { return };
        let path = dir.join("input-helper.log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
            let _ = std::fs::rename(&path, dir.join("input-helper.prev.log"));
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(f, "{} {}", clock_stamp(), msg.as_ref());
        }
    }

    fn current_session() -> Option<u32> {
        let mut s = 0u32;
        (unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut s) } != 0).then_some(s)
    }

    fn token_user_sid(token: HANDLE) -> Option<(Vec<u8>, String)> {
        unsafe {
            let mut needed = 0u32;
            GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed);
            if needed == 0 {
                return None;
            }
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr() as *mut c_void,
                needed,
                &mut needed,
            ) == 0
            {
                return None;
            }
            let sid = (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid;
            let mut text: PWSTR = null_mut();
            if ConvertSidToStringSidW(sid, &mut text) == 0 {
                return None;
            }
            let s = from_wide_ptr(text);
            LocalFree(text as HLOCAL);
            Some((buf, s))
        }
    }

    fn is_local_system() -> bool {
        unsafe {
            let mut tok: HANDLE = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
                return false;
            }
            let _g = OwnedHandle(tok);
            let Some((buf, _)) = token_user_sid(tok) else {
                return false;
            };
            let sid = (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid;
            IsWellKnownSid(sid, WinLocalSystemSid) != 0
        }
    }

    /// The SID of the user signed in to `session`, or `None` before anyone signs in.
    fn session_user_sid(session: u32) -> Option<String> {
        unsafe {
            let mut tok: HANDLE = null_mut();
            if WTSQueryUserToken(session, &mut tok) == 0 {
                return None;
            }
            let _g = OwnedHandle(tok);
            token_user_sid(tok).map(|(_, s)| s)
        }
    }

    fn process_image(pid: u32) -> Option<PathBuf> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let _g = OwnedHandle(h);
            let mut buf = vec![0u16; 1024];
            let mut len = buf.len() as u32;
            if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) == 0 {
                return None;
            }
            Some(PathBuf::from(OsString::from_wide(&buf[..len as usize])))
        }
    }

    fn owner_is_local_system(h: HANDLE) -> bool {
        unsafe {
            let mut owner: PSID = null_mut();
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            if GetSecurityInfo(
                h,
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sd,
            ) != 0
            {
                return false;
            }
            let ok = !owner.is_null() && IsWellKnownSid(owner, WinLocalSystemSid) != 0;
            LocalFree(sd as HLOCAL);
            ok
        }
    }

    fn read_reply(mut io: &File) -> std::io::Result<HelperReply> {
        let mut b = [0u8; FRAME_LEN];
        io.read_exact(&mut b)?;
        HelperReply::decode(&b)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad helper reply"))
    }

    // ---------------------------------------------------------------------
    // App side: the pipe link
    // ---------------------------------------------------------------------

    enum Op {
        Frame(HelperReq),
        Query(mpsc::Sender<HelperReply>),
    }

    /// WinGlide's connection to the SYSTEM agent. One background thread owns the pipe and does
    /// all its I/O, so the mesh thread never blocks on it (cursor queries wait 25 ms at most).
    pub struct PipeLink {
        tx: SyncSender<Op>,
    }

    impl PipeLink {
        pub fn start() -> Self {
            let (tx, rx) = mpsc::sync_channel::<Op>(4096);
            let _ = std::thread::Builder::new()
                .name("winglide-input-helper".into())
                .spawn(move || io_loop(rx));
            Self { tx }
        }
    }

    impl HelperLink for PipeLink {
        fn is_connected(&self) -> bool {
            CONNECTED.load(Ordering::Acquire)
        }

        fn try_send(&self, req: HelperReq) -> bool {
            self.is_connected() && self.tx.try_send(Op::Frame(req)).is_ok()
        }

        fn query_cursor(&self) -> Option<(i32, i32)> {
            if !self.is_connected() {
                return None;
            }
            let (rtx, rrx) = mpsc::channel();
            self.tx.try_send(Op::Query(rtx)).ok()?;
            rrx.recv_timeout(Duration::from_millis(25))
                .ok()
                .filter(|r| r.ok)
                .map(|r| (r.x, r.y))
        }
    }

    enum ConnectError {
        /// No agent is listening: the helper is not installed, stopped, or still starting.
        NotRunning,
        Refused(String),
    }

    fn connect_agent() -> Result<File, ConnectError> {
        let session = current_session().ok_or(ConnectError::NotRunning)?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(pipe_name(session))
            .map_err(|e| match e.raw_os_error() {
                Some(2) | Some(231) => ConnectError::NotRunning,
                _ => ConnectError::Refused(format!("cannot open the helper pipe: {e}")),
            })?;
        // Only the service's SYSTEM agent can create a pipe owned by SYSTEM; never hand our
        // keystrokes to a look-alike pipe another program created first.
        if !owner_is_local_system(file.as_raw_handle() as HANDLE) {
            return Err(ConnectError::Refused(
                "the Input Helper pipe is not owned by SYSTEM; ignoring it".into(),
            ));
        }
        let mut io = &file;
        let hello = HelperReq::Hello {
            version: PROTO_VERSION,
        };
        io.write_all(&hello.encode())
            .map_err(|e| ConnectError::Refused(format!("helper handshake failed: {e}")))?;
        let r = read_reply(&file)
            .map_err(|e| ConnectError::Refused(format!("helper handshake failed: {e}")))?;
        if r.version != PROTO_VERSION {
            return Err(ConnectError::Refused(format!(
                "the installed Input Helper speaks v{}, this WinGlide v{PROTO_VERSION}: reinstall it from System & Logs",
                r.version
            )));
        }
        Ok(file)
    }

    fn io_loop(rx: Receiver<Op>) {
        let mut last_refusal = String::new();
        loop {
            match connect_agent() {
                Ok(file) => {
                    last_refusal.clear();
                    CONNECTED.store(true, Ordering::Release);
                    STATUS_DIRTY.store(true, Ordering::Relaxed);
                    app_log(
                        "Admin Input Helper connected: remote input now reaches UAC prompts, the lock screen and admin windows",
                    );
                    let res = serve_link(&file, &rx);
                    CONNECTED.store(false, Ordering::Release);
                    STATUS_DIRTY.store(true, Ordering::Relaxed);
                    match res {
                        Ok(()) => return, // the driver is gone: WinGlide is shutting down
                        Err(e) => app_log(format!("Admin Input Helper disconnected ({e})")),
                    }
                    while rx.try_recv().is_ok() {}
                }
                Err(ConnectError::Refused(why)) if why != last_refusal => {
                    app_log(format!("Admin Input Helper not used: {why}"));
                    last_refusal = why;
                }
                Err(_) => {}
            }
            // Retry every 2 s; anything queued meanwhile was already sent directly by the driver.
            let until = Instant::now() + Duration::from_secs(2);
            loop {
                let now = Instant::now();
                if now >= until {
                    break;
                }
                match rx.recv_timeout(until - now) {
                    Ok(_) => {}
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    }

    fn serve_link(file: &File, rx: &Receiver<Op>) -> std::io::Result<()> {
        let mut io = file;
        loop {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Op::Frame(req)) => io.write_all(&req.encode())?,
                Ok(Op::Query(reply_tx)) => {
                    io.write_all(&HelperReq::QueryCursor.encode())?;
                    let _ = reply_tx.send(read_reply(file)?);
                }
                Err(RecvTimeoutError::Timeout) => {
                    // Keep-alive: notices a stopped service even while nobody is typing.
                    io.write_all(
                        &HelperReq::Hello {
                            version: PROTO_VERSION,
                        }
                        .encode(),
                    )?;
                    read_reply(file)?;
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    // ---------------------------------------------------------------------
    // Agent: SYSTEM, in the user's session, following the input desktop
    // ---------------------------------------------------------------------

    struct DesktopFollower {
        current: HDESK,
        name: String,
        last_error: Option<u32>,
    }

    impl DesktopFollower {
        fn new() -> Self {
            Self {
                current: null_mut(),
                name: String::new(),
                last_error: None,
            }
        }

        fn desktop_name(h: HDESK) -> String {
            let mut buf = [0u16; 128];
            let mut needed = 0u32;
            let ok = unsafe {
                GetUserObjectInformationW(
                    h as HANDLE,
                    UOI_NAME,
                    buf.as_mut_ptr() as *mut c_void,
                    (buf.len() * 2) as u32,
                    &mut needed,
                )
            };
            if ok == 0 {
                return String::new();
            }
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..n])
        }

        /// Attach this thread to whichever desktop has input now (`Default`, or `Winlogon` for
        /// UAC prompts and the lock screen). True while it is the secure desktop.
        fn follow(&mut self) -> bool {
            unsafe {
                let h = OpenInputDesktop(0, 0, GENERIC_ALL);
                if h.is_null() {
                    return self.is_secure();
                }
                let name = Self::desktop_name(h);
                if !self.current.is_null() && name.eq_ignore_ascii_case(&self.name) {
                    CloseDesktop(h);
                } else if SetThreadDesktop(h) != 0 {
                    if !self.current.is_null() {
                        CloseDesktop(self.current);
                    }
                    self.current = h;
                    helper_log(format!("Agent now injecting on the {name} desktop"));
                    self.name = name;
                    self.last_error = None;
                } else {
                    let e = last_error();
                    CloseDesktop(h);
                    if self.last_error != Some(e) {
                        helper_log(format!(
                            "Agent could not switch to the {name} desktop (error {e})"
                        ));
                        self.last_error = Some(e);
                    }
                }
                self.is_secure()
            }
        }

        fn is_secure(&self) -> bool {
            self.name.eq_ignore_ascii_case("Winlogon")
        }
    }

    fn create_pipe(name: &str, sddl: &str) -> Result<HANDLE, String> {
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            ) == 0
            {
                return Err(format!(
                    "bad pipe security descriptor (error {})",
                    last_error()
                ));
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let h = CreateNamedPipeW(
                wide(name).as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                64 * 1024,
                0,
                &sa,
            );
            let err = last_error();
            LocalFree(sd as HLOCAL);
            if h == INVALID_HANDLE_VALUE {
                return Err(format!("cannot create {name} (error {err})"));
            }
            Ok(h)
        }
    }

    /// The client must be a `winglide.exe` in this session.
    fn check_client(pipe: HANDLE, session: u32) -> Result<String, String> {
        unsafe {
            let mut client_session = u32::MAX;
            if GetNamedPipeClientSessionId(pipe, &mut client_session) == 0
                || client_session != session
            {
                return Err(format!("client from session {client_session} refused"));
            }
            let mut pid = 0u32;
            GetNamedPipeClientProcessId(pipe, &mut pid);
            let img = process_image(pid).ok_or_else(|| format!("client pid {pid} unreadable"))?;
            let is_winglide = img
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("winglide.exe"));
            if !is_winglide {
                return Err(format!("client {} refused", img.display()));
            }
            Ok(format!("{} pid {pid}", img.display()))
        }
    }

    fn serve_client(
        pipe: HANDLE,
        driver: &Win32Driver,
        desk: &mut DesktopFollower,
    ) -> std::io::Result<()> {
        // Borrow the pipe as a File without closing it on drop.
        let file = ManuallyDrop::new(unsafe { File::from_raw_handle(pipe) });
        let mut io: &File = &file;
        let mut buf = [0u8; FRAME_LEN];
        loop {
            io.read_exact(&mut buf)?;
            let req = HelperReq::decode(&buf).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "unknown frame")
            })?;
            let secure = desk.follow();
            if let Some(reply) = apply_request(driver, req, secure) {
                io.write_all(&reply.encode())?;
            }
        }
    }

    /// `winglide.exe --input-agent`: started by the service, never by hand.
    pub fn run_agent() -> i32 {
        if !is_local_system() {
            eprintln!("--input-agent is started by the WinGlide Input Helper service");
            return 5;
        }
        let Some(session) = current_session() else {
            return 6;
        };
        let Some(user_sid) = session_user_sid(session) else {
            return 2; // nobody signed in yet
        };
        let _ = LOG_SINK.set(|m| helper_log(m));
        let name = pipe_name(session);
        let pipe = match create_pipe(&name, &pipe_sddl(&user_sid)) {
            Ok(p) => p,
            Err(e) => {
                helper_log(format!("Agent stopped: {e}"));
                return 3;
            }
        };
        helper_log(format!("Agent ready in session {session} on {name}"));
        let driver = Win32Driver::new();
        let mut desk = DesktopFollower::new();
        desk.follow();
        loop {
            unsafe {
                if ConnectNamedPipe(pipe, null_mut()) == 0 && last_error() != ERROR_PIPE_CONNECTED {
                    DisconnectNamedPipe(pipe);
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            }
            match check_client(pipe, session) {
                Ok(who) => {
                    helper_log(format!("WinGlide connected ({who})"));
                    let res = serve_client(pipe, &driver, &mut desk);
                    desk.follow();
                    driver.release_all_injected();
                    helper_log(format!(
                        "WinGlide disconnected ({})",
                        res.err().map(|e| e.to_string()).unwrap_or_default()
                    ));
                }
                Err(why) => helper_log(format!("Agent refused a connection: {why}")),
            }
            unsafe { DisconnectNamedPipe(pipe) };
        }
    }

    // ---------------------------------------------------------------------
    // Service host: LocalSystem supervisor for the per-session agent
    // ---------------------------------------------------------------------

    static SVC_STOP: AtomicBool = AtomicBool::new(false);
    static SVC_STATUS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static SVC_CHECKPOINT: AtomicU32 = AtomicU32::new(0);

    fn report(state: u32) {
        let h: SERVICE_STATUS_HANDLE = SVC_STATUS.load(Ordering::SeqCst);
        if h.is_null() {
            return;
        }
        let pending = state == SERVICE_START_PENDING || state == SERVICE_STOP_PENDING;
        let st = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: if state == SERVICE_RUNNING {
                SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
            } else {
                0
            },
            dwWin32ExitCode: NO_ERROR,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: if pending {
                SVC_CHECKPOINT.fetch_add(1, Ordering::SeqCst) + 1
            } else {
                0
            },
            dwWaitHint: if pending { 5000 } else { 0 },
        };
        unsafe { SetServiceStatus(h, &st) };
    }

    unsafe extern "system" fn service_control(
        control: u32,
        _event: u32,
        _data: *mut c_void,
        _ctx: *mut c_void,
    ) -> u32 {
        match control {
            SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
                SVC_STOP.store(true, Ordering::SeqCst);
                report(SERVICE_STOP_PENDING);
                NO_ERROR
            }
            SERVICE_CONTROL_INTERROGATE => NO_ERROR,
            _ => ERROR_CALL_NOT_IMPLEMENTED,
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
        let name = wide(SERVICE_NAME);
        let h =
            unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(service_control), null()) };
        if h.is_null() {
            return;
        }
        SVC_STATUS.store(h, Ordering::SeqCst);
        report(SERVICE_START_PENDING);
        report(SERVICE_RUNNING);
        helper_log("Service started");
        supervise();
        helper_log("Service stopped");
        report(SERVICE_STOPPED);
    }

    /// `winglide.exe --input-service`: entered by the Service Control Manager.
    pub fn run_service() -> i32 {
        let mut name = wide(SERVICE_NAME);
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: name.as_mut_ptr(),
                lpServiceProc: Some(service_main),
            },
            SERVICE_TABLE_ENTRYW {
                lpServiceName: null_mut(),
                lpServiceProc: None,
            },
        ];
        if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
            let e = last_error();
            if e == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT {
                eprintln!("--input-service is started by Windows (service {SERVICE_NAME})");
            }
            return e as i32;
        }
        0
    }

    struct AgentProcess {
        job: HANDLE,
        process: HANDLE,
    }

    impl AgentProcess {
        fn exit_code(&self) -> Option<u32> {
            unsafe {
                if WaitForSingleObject(self.process, 0) != WAIT_OBJECT_0 {
                    return None;
                }
                let mut code = 0u32;
                GetExitCodeProcess(self.process, &mut code);
                Some(code)
            }
        }
    }

    impl Drop for AgentProcess {
        fn drop(&mut self) {
            unsafe {
                TerminateJobObject(self.job, 0);
                WaitForSingleObject(self.process, 3000);
                CloseHandle(self.process);
                CloseHandle(self.job);
            }
        }
    }

    fn enable_privilege(token: HANDLE, name: PCWSTR) -> bool {
        unsafe {
            let mut tp: TOKEN_PRIVILEGES = zeroed();
            tp.PrivilegeCount = 1;
            tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
            if LookupPrivilegeValueW(null(), name, &mut tp.Privileges[0].Luid) == 0 {
                return false;
            }
            AdjustTokenPrivileges(token, 0, &tp, 0, null_mut(), null_mut()) != 0
                && last_error() == 0
        }
    }

    /// Start `--input-agent` in `session` with a copy of this service's SYSTEM token, inside a
    /// kill-on-close job so it never outlives the service.
    fn launch_agent(exe: &Path, session: u32) -> Result<AgentProcess, String> {
        unsafe {
            let mut own: HANDLE = null_mut();
            if OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY,
                &mut own,
            ) == 0
            {
                return Err(format!("OpenProcessToken failed ({})", last_error()));
            }
            let _own = OwnedHandle(own);
            if !enable_privilege(own, SE_TCB_NAME) {
                return Err(format!("SeTcbPrivilege unavailable ({})", last_error()));
            }
            enable_privilege(own, SE_ASSIGNPRIMARYTOKEN_NAME);
            enable_privilege(own, SE_INCREASE_QUOTA_NAME);

            let mut primary: HANDLE = null_mut();
            if DuplicateTokenEx(
                own,
                TOKEN_ALL_ACCESS,
                null(),
                SecurityImpersonation,
                TokenPrimary,
                &mut primary,
            ) == 0
            {
                return Err(format!("DuplicateTokenEx failed ({})", last_error()));
            }
            let _primary = OwnedHandle(primary);
            if SetTokenInformation(
                primary,
                TokenSessionId,
                &session as *const u32 as *const c_void,
                size_of::<u32>() as u32,
            ) == 0
            {
                return Err(format!(
                    "cannot move the token to session {session} ({})",
                    last_error()
                ));
            }

            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(format!("CreateJobObject failed ({})", last_error()));
            }
            let job_guard = OwnedHandle(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(format!("job limits failed ({})", last_error()));
            }

            let mut desktop = wide(r"winsta0\default");
            let mut si: STARTUPINFOW = zeroed();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            si.lpDesktop = desktop.as_mut_ptr();
            let mut pi: PROCESS_INFORMATION = zeroed();
            let app = wide(exe.as_os_str());
            let mut cmd = wide(format!("\"{}\" --input-agent", exe.display()));
            let cwd = wide(exe.parent().unwrap_or(exe).as_os_str());
            if CreateProcessAsUserW(
                primary,
                app.as_ptr(),
                cmd.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_SUSPENDED | CREATE_NO_WINDOW,
                null(),
                cwd.as_ptr(),
                &si,
                &mut pi,
            ) == 0
            {
                return Err(format!("CreateProcessAsUser failed ({})", last_error()));
            }
            let _thread = OwnedHandle(pi.hThread);
            if AssignProcessToJobObject(job, pi.hProcess) == 0 {
                let e = last_error();
                TerminateProcess(pi.hProcess, 1);
                CloseHandle(pi.hProcess);
                return Err(format!("AssignProcessToJobObject failed ({e})"));
            }
            ResumeThread(pi.hThread);
            std::mem::forget(job_guard);
            Ok(AgentProcess {
                job,
                process: pi.hProcess,
            })
        }
    }

    fn supervise() {
        let Ok(exe) = std::env::current_exe() else {
            helper_log("Service cannot locate its own binary");
            return;
        };
        let mut agent: Option<AgentProcess> = None;
        let mut session = u32::MAX;
        let mut retry_at = Instant::now();
        let mut last_problem = String::new();
        while !SVC_STOP.load(Ordering::SeqCst) {
            let console = unsafe { WTSGetActiveConsoleSessionId() };
            if console != session {
                agent = None; // drop = terminate the old session's agent
                session = console;
                retry_at = Instant::now();
            }
            if let Some(code) = agent.as_ref().and_then(AgentProcess::exit_code) {
                agent = None;
                helper_log(format!("Agent exited with code {code}; restarting"));
                retry_at = Instant::now() + Duration::from_secs(2);
            }
            if agent.is_none() && console != u32::MAX && console != 0 && Instant::now() >= retry_at
            {
                // Before anyone signs in there is no WinGlide to serve.
                let problem = if session_user_sid(console).is_none() {
                    Some("waiting for someone to sign in".to_string())
                } else {
                    match launch_agent(&exe, console) {
                        Ok(a) => {
                            agent = Some(a);
                            None
                        }
                        Err(e) => Some(e),
                    }
                };
                match problem {
                    None => last_problem.clear(),
                    Some(p) => {
                        if p != last_problem {
                            helper_log(format!("Agent not started in session {console}: {p}"));
                        }
                        last_problem = p;
                        retry_at = Instant::now() + Duration::from_secs(3);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        drop(agent);
    }

    // ---------------------------------------------------------------------
    // Install, remove, status (install/remove run elevated)
    // ---------------------------------------------------------------------

    fn open_scm(access: u32) -> Result<ScHandle, String> {
        let h = unsafe { OpenSCManagerW(null(), null(), access) };
        if h.is_null() {
            return Err(format!(
                "cannot open the Service Control Manager ({})",
                last_error()
            ));
        }
        Ok(ScHandle(h))
    }

    fn stop_and_wait(svc: SC_HANDLE) {
        unsafe {
            let mut st: SERVICE_STATUS = zeroed();
            ControlService(svc, SERVICE_CONTROL_STOP, &mut st);
            let until = Instant::now() + Duration::from_secs(10);
            while Instant::now() < until {
                if QueryServiceStatus(svc, &mut st) == 0 || st.dwCurrentState == SERVICE_STOPPED {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }

    fn require_admin() -> Result<(), String> {
        if unsafe { IsUserAnAdmin() } == 0 {
            return Err("Run this from an administrator prompt (or use System & Logs)".into());
        }
        Ok(())
    }

    fn retry_io(mut f: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
        let mut last = Ok(());
        for _ in 0..30 {
            last = f();
            if last.is_ok() {
                return last;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        last
    }

    /// `winglide.exe --install-input-helper` (elevated): copy this binary to
    /// `%ProgramFiles%\WinGlide`, register `WinGlideInput` as an automatic LocalSystem service with
    /// restart-on-failure, and start it.
    pub fn install_helper() -> Result<String, String> {
        require_admin()?;
        let dir = install_dir().ok_or("Cannot find the Program Files folder")?;
        let target = dir.join("winglide.exe");
        let source =
            std::env::current_exe().map_err(|e| format!("Cannot locate winglide.exe: {e}"))?;
        let cmd = service_command_line(&target)?;
        let scm = open_scm(SC_MANAGER_ALL_ACCESS)?;
        unsafe {
            let name = wide(SERVICE_NAME);
            let existing = OpenServiceW(scm.0, name.as_ptr(), SERVICE_ALL_ACCESS);
            if !existing.is_null() {
                stop_and_wait(existing);
                CloseServiceHandle(existing);
            }
        }
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
        let same = std::fs::canonicalize(&source).ok() == std::fs::canonicalize(&target).ok();
        if !same {
            retry_io(|| std::fs::copy(&source, &target).map(|_| ()))
                .map_err(|e| format!("Cannot copy WinGlide to {}: {e}", target.display()))?;
        }
        unsafe {
            let name = wide(SERVICE_NAME);
            let display = wide(SERVICE_DISPLAY_NAME);
            let bin = wide(&cmd);
            let mut svc = CreateServiceW(
                scm.0,
                name.as_ptr(),
                display.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                bin.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(), // LocalSystem
                null(),
            );
            if svc.is_null() {
                if last_error() != ERROR_SERVICE_EXISTS {
                    return Err(format!("CreateService failed ({})", last_error()));
                }
                svc = OpenServiceW(scm.0, name.as_ptr(), SERVICE_ALL_ACCESS);
                if svc.is_null()
                    || ChangeServiceConfigW(
                        svc,
                        SERVICE_WIN32_OWN_PROCESS,
                        SERVICE_AUTO_START,
                        SERVICE_NO_CHANGE,
                        bin.as_ptr(),
                        null(),
                        null_mut(),
                        null(),
                        wide("LocalSystem").as_ptr(),
                        null(),
                        display.as_ptr(),
                    ) == 0
                {
                    return Err(format!("Updating the service failed ({})", last_error()));
                }
            }
            let svc = ScHandle(svc);
            let mut text = wide(
                "Lets WinGlide's paired laptop click UAC prompts, use the lock screen and control apps running as administrator on this PC.",
            );
            let desc = SERVICE_DESCRIPTIONW {
                lpDescription: text.as_mut_ptr(),
            };
            ChangeServiceConfig2W(
                svc.0,
                SERVICE_CONFIG_DESCRIPTION,
                &desc as *const _ as *const c_void,
            );
            let mut actions = [SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 2000,
            }; 3];
            let failure = SERVICE_FAILURE_ACTIONSW {
                dwResetPeriod: 86400,
                lpRebootMsg: null_mut(),
                lpCommand: null_mut(),
                cActions: actions.len() as u32,
                lpsaActions: actions.as_mut_ptr(),
            };
            ChangeServiceConfig2W(
                svc.0,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                &failure as *const _ as *const c_void,
            );
            if StartServiceW(svc.0, 0, null()) == 0 && last_error() != ERROR_SERVICE_ALREADY_RUNNING
            {
                return Err(format!(
                    "The service was installed but did not start ({})",
                    last_error()
                ));
            }
        }
        let msg = format!(
            "WinGlide Input Helper v{} installed to {} and started",
            env!("CARGO_PKG_VERSION"),
            target.display()
        );
        helper_log(&msg);
        Ok(msg)
    }

    /// `winglide.exe --uninstall-input-helper` (elevated): stop and delete the service and its
    /// Program Files copy.
    pub fn uninstall_helper() -> Result<String, String> {
        require_admin()?;
        let scm = open_scm(SC_MANAGER_ALL_ACCESS)?;
        unsafe {
            let name = wide(SERVICE_NAME);
            let svc = OpenServiceW(scm.0, name.as_ptr(), SERVICE_ALL_ACCESS);
            if svc.is_null() {
                if last_error() != ERROR_SERVICE_DOES_NOT_EXIST {
                    return Err(format!("Cannot open the service ({})", last_error()));
                }
            } else {
                let svc = ScHandle(svc);
                stop_and_wait(svc.0);
                if DeleteService(svc.0) == 0 {
                    return Err(format!("DeleteService failed ({})", last_error()));
                }
            }
        }
        if let Some(dir) = install_dir() {
            let exe = dir.join("winglide.exe");
            if exe.exists() {
                retry_io(|| std::fs::remove_file(&exe)).map_err(|e| {
                    format!(
                        "Service removed, but {} is still in use: {e}",
                        exe.display()
                    )
                })?;
            }
            for log in ["input-helper.log", "input-helper.prev.log"] {
                let _ = std::fs::remove_file(dir.join(log));
            }
            let _ = std::fs::remove_dir(&dir);
        }
        Ok("WinGlide Input Helper removed".into())
    }

    pub fn helper_status() -> HelperStatus {
        unsafe {
            let Ok(scm) = open_scm(SC_MANAGER_CONNECT) else {
                return HelperStatus::Unknown;
            };
            let name = wide(SERVICE_NAME);
            let svc = OpenServiceW(scm.0, name.as_ptr(), SERVICE_QUERY_STATUS);
            if svc.is_null() {
                return if last_error() == ERROR_SERVICE_DOES_NOT_EXIST {
                    HelperStatus::NotInstalled
                } else {
                    HelperStatus::Unknown
                };
            }
            let svc = ScHandle(svc);
            let mut st: SERVICE_STATUS = zeroed();
            if QueryServiceStatus(svc.0, &mut st) == 0 {
                return HelperStatus::Unknown;
            }
            match st.dwCurrentState {
                SERVICE_RUNNING | SERVICE_START_PENDING => HelperStatus::Running,
                _ => HelperStatus::Stopped,
            }
        }
    }

    fn run_elevated(exe: &Path, arg: &str) -> Result<u32, String> {
        unsafe {
            let verb = wide("runas");
            let file = wide(exe.as_os_str());
            let params = wide(arg);
            let mut sei: SHELLEXECUTEINFOW = zeroed();
            sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
            sei.lpVerb = verb.as_ptr();
            sei.lpFile = file.as_ptr();
            sei.lpParameters = params.as_ptr();
            sei.nShow = 0; // SW_HIDE
            if ShellExecuteExW(&mut sei) == 0 {
                let e = last_error();
                return Err(if e == ERROR_CANCELLED {
                    "The Windows admin prompt was declined".into()
                } else {
                    format!("Could not start the admin prompt (error {e})")
                });
            }
            if sei.hProcess.is_null() {
                return Err("The admin process did not start".into());
            }
            let _p = OwnedHandle(sei.hProcess);
            WaitForSingleObject(sei.hProcess, 120_000);
            let mut code = 1u32;
            GetExitCodeProcess(sei.hProcess, &mut code);
            Ok(code)
        }
    }

    /// From the UI: ask Windows for admin rights (one UAC prompt) and install or remove the helper
    /// in the background. The outcome lands in `winglide.log`; the status line refreshes itself.
    pub fn spawn_elevated_helper_action(install: bool) -> Result<(), String> {
        let exe =
            std::env::current_exe().map_err(|e| format!("Cannot locate winglide.exe: {e}"))?;
        std::thread::Builder::new()
            .name("winglide-helper-setup".into())
            .spawn(move || {
                let (arg, what) = if install {
                    ("--install-input-helper", "installed")
                } else {
                    ("--uninstall-input-helper", "removed")
                };
                match run_elevated(&exe, arg) {
                    Ok(0) => app_log(format!("Admin Input Helper {what}")),
                    Ok(code) => app_log(format!(
                        "Admin Input Helper was not {what} (exit code {code}); see input-helper.log in Program Files\\WinGlide"
                    )),
                    Err(e) => app_log(format!("Admin Input Helper was not {what}: {e}")),
                }
                STATUS_DIRTY.store(true, Ordering::Relaxed);
                crate::helpers_cleanup::refresh_inventory_async();
            })
            .map(|_| ())
            .map_err(|e| format!("Could not start the setup thread: {e}"))
    }

    fn input_desktop_from_here() -> String {
        unsafe {
            let h = OpenInputDesktop(0, 0, GENERIC_ALL);
            if h.is_null() {
                return format!("<denied, error {}>", last_error());
            }
            let n = DesktopFollower::desktop_name(h);
            CloseDesktop(h);
            n
        }
    }

    /// `winglide.exe --input-helper-probe[=secs] [--escape]`: run as the signed-in user while a
    /// UAC prompt or admin window is up. Prints what the direct path can do and what the helper
    /// sees; with `--escape`, presses Esc on the secure desktop through the helper (dismissing a
    /// UAC prompt as "No"), proving it can reach it.
    pub fn run_probe(secs: u64, escape: bool) -> i32 {
        println!(
            "WinGlide Admin Input probe for {secs}s (status: {:?})",
            helper_status()
        );
        let helper = match connect_agent() {
            Ok(f) => {
                println!("helper: connected (protocol v{PROTO_VERSION})");
                Some(f)
            }
            Err(ConnectError::NotRunning) => {
                println!("helper: not running");
                None
            }
            Err(ConnectError::Refused(why)) => {
                println!("helper: refused: {why}");
                None
            }
        };
        let start = Instant::now();
        // Give the UAC dialog time to render and take focus, then press Esc (up to 3 times).
        let mut secure_since: Option<Instant> = None;
        let mut last_escape: Option<Instant> = None;
        let mut escapes = 0;
        let mut moved = false;
        while start.elapsed() < Duration::from_secs(secs) {
            let desk = input_desktop_from_here();
            let mut pt = POINT { x: 0, y: 0 };
            let direct_cursor = if unsafe { GetCursorPos(&mut pt) } != 0 {
                format!("ok ({}, {})", pt.x, pt.y)
            } else {
                format!("FAILED error {}", last_error())
            };
            let nudge = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dwExtraInfo: crate::win_input::INJECTED_MARK,
                    },
                },
            };
            let sent = unsafe { SendInput(1, &nudge, size_of::<INPUT>() as i32) };
            let direct_send = if sent == 1 {
                "ok".to_string()
            } else {
                format!("REFUSED error {}", last_error())
            };
            let mut helper_view = "n/a".to_string();
            let mut secure = false;
            if let Some(f) = helper.as_ref() {
                let mut io = f;
                let r = io
                    .write_all(&HelperReq::QueryCursor.encode())
                    .and_then(|_| read_reply(f));
                match r {
                    Ok(r) => {
                        secure = r.secure_desktop;
                        helper_view = format!(
                            "cursor ({}, {}) on {} desktop",
                            r.x,
                            r.y,
                            if r.secure_desktop { "SECURE" } else { "normal" }
                        );
                    }
                    Err(e) => helper_view = format!("error {e}"),
                }
            }
            println!(
                "t={:>4.1}s input desktop={desk:<22} direct GetCursorPos={direct_cursor:<18} direct SendInput={direct_send:<16} helper: {helper_view}",
                start.elapsed().as_secs_f32()
            );
            secure_since = if secure {
                secure_since.or(Some(Instant::now()))
            } else {
                None
            };
            let dialog_ready =
                secure_since.is_some_and(|t| t.elapsed() >= Duration::from_millis(1500));
            // Proof no hand can fake: place the cursor, move it by an exact delta with SendInput on
            // the secure desktop, and read it back through the helper. Done the moment the secure
            // desktop appears (~60 ms), before a hand can reach the prompt.
            if escape
                && secure
                && !moved
                && let Some(f) = helper.as_ref()
            {
                let mut io = f;
                let probe_move = io
                    .write_all(&HelperReq::SetCursor { x: 200, y: 200 }.encode())
                    .and_then(|_| io.write_all(&HelperReq::MoveRel { dx: 150, dy: 90 }.encode()))
                    .and_then(|_| {
                        std::thread::sleep(Duration::from_millis(60));
                        io.write_all(&HelperReq::QueryCursor.encode())
                    })
                    .and_then(|_| read_reply(f));
                match probe_move {
                    Ok(r) => println!(
                        "helper: SetCursor(200,200) + SendInput move (+150,+90) on the {} desktop -> cursor ({}, {}), expected (350, 290): {}",
                        if r.secure_desktop { "SECURE" } else { "normal" },
                        r.x,
                        r.y,
                        if (r.x, r.y) == (350, 290) {
                            "EXACT"
                        } else {
                            "MISMATCH"
                        }
                    ),
                    Err(e) => println!("helper: move probe failed: {e}"),
                }
                moved = true;
                last_escape = Some(Instant::now() - Duration::from_millis(700));
            }
            let spaced = last_escape.is_none_or(|t| t.elapsed() >= Duration::from_millis(1200));
            if escape
                && moved
                && dialog_ready
                && spaced
                && escapes < 3
                && let Some(f) = helper.as_ref()
            {
                let mut io = f;
                for down in [true, false] {
                    let _ = io.write_all(
                        &HelperReq::Key {
                            vk: 0x1B,
                            scan: 0x01,
                            extended: false,
                            down,
                        }
                        .encode(),
                    );
                }
                escapes += 1;
                last_escape = Some(Instant::now());
                println!("helper: pressed Esc on the secure desktop (#{escapes})");
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        0
    }
}

// =========================================================================
// Other platforms: no helper; WinGlide's driver is used directly.
// =========================================================================

#[cfg(not(windows))]
pub struct PipeLink;

#[cfg(not(windows))]
impl PipeLink {
    pub fn start() -> Self {
        Self
    }
}

#[cfg(not(windows))]
impl HelperLink for PipeLink {
    fn is_connected(&self) -> bool {
        false
    }
    fn try_send(&self, _req: HelperReq) -> bool {
        false
    }
    fn query_cursor(&self) -> Option<(i32, i32)> {
        None
    }
}

#[cfg(not(windows))]
pub fn helper_status() -> HelperStatus {
    HelperStatus::NotInstalled
}

#[cfg(not(windows))]
pub fn spawn_elevated_helper_action(_install: bool) -> Result<(), String> {
    Err("The Admin Input Helper is Windows only".into())
}

#[cfg(not(windows))]
pub fn install_helper() -> Result<String, String> {
    Err("The Admin Input Helper is Windows only".into())
}

#[cfg(not(windows))]
pub fn uninstall_helper() -> Result<String, String> {
    Err("The Admin Input Helper is Windows only".into())
}

#[cfg(not(windows))]
pub fn run_service() -> i32 {
    1
}

#[cfg(not(windows))]
pub fn run_agent() -> i32 {
    1
}

#[cfg(not(windows))]
pub fn run_probe(_secs: u64, _escape: bool) -> i32 {
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edge::MonitorRect;
    use crate::protocol::MouseBtn;
    use crate::win_input::{InputDriver, VirtualDriver};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    fn one_monitor() -> Vec<MonitorRect> {
        vec![MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }]
    }

    #[test]
    fn helper_frames_roundtrip_every_request_and_reply() {
        let reqs = [
            HelperReq::Hello {
                version: PROTO_VERSION,
            },
            HelperReq::Key {
                vk: 0x41,
                scan: 0x1E,
                extended: false,
                down: true,
            },
            HelperReq::Key {
                vk: 0x2E,
                scan: 0x53,
                extended: true,
                down: false,
            },
            HelperReq::MoveRel { dx: -37, dy: 1200 },
            HelperReq::Button {
                button: MouseBtn::Forward,
                down: true,
            },
            HelperReq::Wheel {
                horizontal: true,
                delta: -240,
            },
            HelperReq::SetCursor { x: -1920, y: 45 },
            HelperReq::QueryCursor,
            HelperReq::ReleaseAll,
        ];
        for r in reqs {
            assert_eq!(HelperReq::decode(&r.encode()), Some(r), "{r:?}");
        }
        let rep = HelperReply {
            version: PROTO_VERSION,
            ok: true,
            secure_desktop: true,
            x: -5,
            y: 2160,
        };
        assert_eq!(HelperReply::decode(&rep.encode()), Some(rep));

        // Garbage, a reply, or an unknown mouse button is never accepted as a request.
        assert_eq!(HelperReq::decode(&[0xEE; FRAME_LEN]), None);
        assert_eq!(HelperReq::decode(&rep.encode()), None);
        let mut bad_btn = HelperReq::Button {
            button: MouseBtn::Left,
            down: true,
        }
        .encode();
        bad_btn[2] = 9;
        assert_eq!(HelperReq::decode(&bad_btn), None);
    }

    #[derive(Default)]
    struct FakeLink {
        connected: AtomicBool,
        sent: Mutex<Vec<HelperReq>>,
        cursor: Mutex<Option<(i32, i32)>>,
    }

    impl FakeLink {
        fn sent(&self) -> Vec<HelperReq> {
            self.sent.lock().unwrap().clone()
        }
    }

    impl HelperLink for Arc<FakeLink> {
        fn is_connected(&self) -> bool {
            self.connected.load(Ordering::SeqCst)
        }
        fn try_send(&self, req: HelperReq) -> bool {
            if !self.is_connected() {
                return false;
            }
            self.sent.lock().unwrap().push(req);
            true
        }
        fn query_cursor(&self) -> Option<(i32, i32)> {
            *self.cursor.lock().unwrap()
        }
    }

    #[test]
    fn routed_driver_sends_input_through_helper_while_connected() {
        let direct = Arc::new(VirtualDriver::new(one_monitor(), (100, 100)));
        let link = Arc::new(FakeLink::default());
        link.connected.store(true, Ordering::SeqCst);
        let d = RoutedDriver::new(direct.clone(), link.clone());

        d.inject_key(0x41, 0x1E, false, true);
        d.inject_mouse_move(5, -3);
        d.inject_mouse_button(MouseBtn::Left, true);
        d.inject_mouse_wheel(false, 120);

        assert_eq!(
            link.sent(),
            vec![
                HelperReq::Key {
                    vk: 0x41,
                    scan: 0x1E,
                    extended: false,
                    down: true
                },
                HelperReq::MoveRel { dx: 5, dy: -3 },
                HelperReq::Button {
                    button: MouseBtn::Left,
                    down: true
                },
                HelperReq::Wheel {
                    horizontal: false,
                    delta: 120
                },
            ]
        );
        // Nothing took the direct path, which Windows blocks for admin windows and UAC prompts.
        assert!(direct.recorded_keys().is_empty());
        assert_eq!(direct.cursor_pos(), (100, 100));
    }

    #[test]
    fn routed_driver_injects_directly_when_helper_is_absent() {
        let direct = Arc::new(VirtualDriver::new(one_monitor(), (100, 100)));
        let link = Arc::new(FakeLink::default());
        let d = RoutedDriver::new(direct.clone(), link.clone());

        d.inject_key(0x41, 0x1E, false, true);
        d.inject_mouse_move(5, -3);

        assert!(link.sent().is_empty());
        assert_eq!(direct.recorded_keys(), vec![(0x41, true)]);
        assert_eq!(direct.cursor_pos(), (105, 97));
    }

    #[test]
    fn set_cursor_reaches_the_helper_and_the_direct_path() {
        let direct = Arc::new(VirtualDriver::new(one_monitor(), (100, 100)));
        let link = Arc::new(FakeLink::default());
        link.connected.store(true, Ordering::SeqCst);
        let d = RoutedDriver::new(direct.clone(), link.clone());

        d.set_cursor_pos(10, 20);

        assert_eq!(link.sent(), vec![HelperReq::SetCursor { x: 10, y: 20 }]);
        assert_eq!(direct.cursor_pos(), (10, 20));
    }

    #[test]
    fn helper_disconnect_releases_keys_it_was_holding() {
        let direct = Arc::new(VirtualDriver::new(one_monitor(), (100, 100)));
        let link = Arc::new(FakeLink::default());
        link.connected.store(true, Ordering::SeqCst);
        let d = RoutedDriver::new(direct.clone(), link.clone());

        d.inject_key(0x10, 0x2A, false, true); // Shift held through the helper
        d.inject_key(0x41, 0x1E, false, true);
        d.inject_key(0x41, 0x1E, false, false); // A released: no longer held
        link.connected.store(false, Ordering::SeqCst);
        d.inject_key(0x42, 0x30, false, true);

        // Shift is released on the direct path before new input, so it never sticks.
        assert_eq!(direct.recorded_keys(), vec![(0x10, false), (0x42, true)]);
    }

    struct NoCursorDriver(VirtualDriver);

    impl InputDriver for NoCursorDriver {
        fn monitors(&self) -> Vec<MonitorRect> {
            self.0.monitors()
        }
        fn cursor_pos(&self) -> (i32, i32) {
            (0, 0)
        }
        fn try_cursor_pos(&self) -> Option<(i32, i32)> {
            None // GetCursorPos fails while the secure desktop has input
        }
        fn set_cursor_pos(&self, x: i32, y: i32) {
            self.0.set_cursor_pos(x, y)
        }
        fn is_fullscreen_active(&self, m: &[MonitorRect]) -> bool {
            self.0.is_fullscreen_active(m)
        }
        fn inject_key(&self, vk: u16, scan: u16, extended: bool, down: bool) {
            self.0.inject_key(vk, scan, extended, down)
        }
        fn inject_mouse_move(&self, dx: i32, dy: i32) {
            self.0.inject_mouse_move(dx, dy)
        }
        fn inject_mouse_button(&self, button: MouseBtn, down: bool) {
            self.0.inject_mouse_button(button, down)
        }
        fn inject_mouse_wheel(&self, horizontal: bool, delta: i32) {
            self.0.inject_mouse_wheel(horizontal, delta)
        }
        fn release_all_injected(&self) {
            self.0.release_all_injected()
        }
    }

    #[test]
    fn cursor_on_secure_desktop_comes_from_helper_never_zero_zero() {
        let direct = Arc::new(NoCursorDriver(VirtualDriver::new(one_monitor(), (0, 0))));
        let link = Arc::new(FakeLink::default());
        link.connected.store(true, Ordering::SeqCst);
        *link.cursor.lock().unwrap() = Some((812, 433));
        let d = RoutedDriver::new(direct, link.clone());

        assert_eq!(d.cursor_pos(), (812, 433));

        // Helper gone too: keep the last known position instead of jumping to the top-left corner.
        link.connected.store(false, Ordering::SeqCst);
        *link.cursor.lock().unwrap() = None;
        assert_eq!(d.cursor_pos(), (812, 433));
    }

    #[test]
    fn agent_applies_frames_to_its_driver_and_answers_cursor_queries() {
        let drv = VirtualDriver::new(one_monitor(), (500, 500));

        let key = HelperReq::Key {
            vk: 0x5B,
            scan: 0x5B,
            extended: true,
            down: true,
        };
        assert_eq!(apply_request(&drv, key, false), None);
        apply_request(&drv, HelperReq::MoveRel { dx: 10, dy: -20 }, false);
        assert_eq!(drv.cursor_pos(), (510, 480));
        apply_request(&drv, HelperReq::SetCursor { x: 7, y: 8 }, false);
        assert_eq!(drv.cursor_pos(), (7, 8));

        let r = apply_request(&drv, HelperReq::QueryCursor, true).expect("reply");
        assert!(r.ok && r.secure_desktop);
        assert_eq!((r.x, r.y, r.version), (7, 8, PROTO_VERSION));
        let hello = apply_request(
            &drv,
            HelperReq::Hello {
                version: PROTO_VERSION,
            },
            false,
        )
        .expect("hello reply");
        assert!(hello.ok && !hello.secure_desktop);

        apply_request(&drv, HelperReq::ReleaseAll, false);
        assert_eq!(drv.recorded_keys(), vec![(0x5B, true), (0x5B, false)]);
    }

    #[test]
    fn pipe_is_private_to_system_and_the_signed_in_user() {
        let sddl = pipe_sddl("S-1-5-21-1-2-3-1001");
        assert!(sddl.starts_with("O:SYD:P"), "{sddl}");
        assert!(sddl.contains("(A;;GA;;;SY)"), "{sddl}");
        assert!(sddl.contains("(A;;GRGW;;;S-1-5-21-1-2-3-1001)"), "{sddl}");
        for broad in [";WD)", ";AU)", ";IU)", ";BU)", ";AN)", ";NU)"] {
            assert!(!sddl.contains(broad), "{sddl} grants {broad}");
        }
        assert_eq!(pipe_name(3), r"\\.\pipe\WinGlideInput-3");
    }

    #[cfg(windows)]
    #[test]
    fn service_command_line_quotes_the_protected_binary() {
        assert_eq!(
            service_command_line(Path::new(r"C:\Program Files\WinGlide\winglide.exe")).unwrap(),
            r#""C:\Program Files\WinGlide\winglide.exe" --input-service"#
        );
        assert!(service_command_line(Path::new(r#"C:\evil"\x.exe"#)).is_err());
        assert!(service_command_line(Path::new(r"relative\winglide.exe")).is_err());
    }
}
