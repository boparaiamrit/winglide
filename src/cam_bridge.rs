//! Windows 11 Native Shared Webcam Engine for WinGlide:
//! - Enumerates local physical cameras via Media Foundation (filtering out IR & WinGlide virtual cams).
//! - Captures 720p @ 30 fps on demand ONLY when the paired laptop's virtual camera is opened by an app
//!   (Zoom, Microsoft Teams, Google Meet, Chrome, Edge, Discord, OBS, or Windows Camera) -> sender
//!   webcam LED stays OFF whenever idle!
//! - Encodes 720p JPEG frames (~40–70 KB) on sender, decodes to NV12 on receiver, and feeds our
//!   pure-Rust `winglide_vcam.dll` Windows 11 `MFCreateVirtualCamera` COM source via page-cached
//!   double-buffered shared memory in `C:\ProgramData\WinGlide\`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const CAM_WIDTH: u32 = 1280;
pub const CAM_HEIGHT: u32 = 720;
pub const CAM_FPS: u8 = 30;
pub const NV12_BYTES: usize = (CAM_WIDTH as usize) * (CAM_HEIGHT as usize) * 3 / 2;

pub const VCAM_CLSID_STR: &str = "{8E4C7A93-4F29-4D9E-A510-7B6E2C4D89F2}";
pub const VCAM_DIR: &str = r"C:\ProgramData\WinGlide";
pub const VCAM_DLL_DST: &str = r"C:\ProgramData\WinGlide\winglide_vcam.dll";
pub const FRAME_FILE_PATH: &str = r"C:\ProgramData\WinGlide\vcam_frame.bin";
pub const DEMAND_FILE_PATH: &str = r"C:\ProgramData\WinGlide\vcam_demand.bin";

const FRAME_MAGIC: u32 = 0x5747_5643; // "WGVC"
const DEMAND_MAGIC: u32 = 0x5747_5644; // "WGVD"

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CameraDevice {
    pub friendly_name: String,
    pub symbolic_link: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CameraInventory {
    pub devices: Vec<CameraDevice>,
    pub vcam_registered: bool,
    pub vcam_dll_available: bool,
}

#[repr(C)]
struct FrameShm {
    magic: AtomicU32,
    version: AtomicU32,
    width: AtomicU32,
    height: AtomicU32,
    seq: AtomicU64,
    active_slot: AtomicU32,
    _pad: AtomicU32,
    timestamp_ms: AtomicU64,
    _reserved: [u8; 24],
    slots: [[u8; NV12_BYTES]; 2],
}

#[repr(C)]
struct DemandShm {
    magic: AtomicU32,
    active_streams: AtomicU32,
    last_sample_ms: AtomicU64,
    _reserved: [u8; 48],
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(windows)]
fn ensure_mf_started() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| unsafe {
        use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_NOSOCKET, MFStartup};
        let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
    });
}

/// Locate the bundled `winglide_vcam.dll` (beside the running exe, in ProgramData, or in target/release).
pub fn locate_vcam_dll() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let beside = dir.join("winglide_vcam.dll");
        if beside.is_file() {
            return Some(beside);
        }
    }
    let installed = PathBuf::from(VCAM_DLL_DST);
    if installed.is_file() {
        return Some(installed);
    }
    None
}

/// Returns true if `winglide_vcam.dll` is registered in HKLM CLSID and exists on disk.
#[cfg(windows)]
pub fn is_vcam_registered() -> bool {
    use windows::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows::core::PCWSTR;

    let subkey: Vec<u16> = format!(r"SOFTWARE\Classes\CLSID\{VCAM_CLSID_STR}\InprocServer32")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut buf = [0u16; 512];
    let mut bytes = (buf.len() * 2) as u32;
    let st = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut bytes),
        )
    };
    if st.is_err() || bytes < 4 {
        return false;
    }
    let _ = KEY_READ;
    let chars = (bytes as usize / 2).saturating_sub(1);
    let path = String::from_utf16_lossy(&buf[..chars]);
    PathBuf::from(path.trim()).is_file()
}

#[cfg(not(windows))]
pub fn is_vcam_registered() -> bool {
    false
}

/// Launch a one-time UAC prompt to install `C:\ProgramData\WinGlide\winglide_vcam.dll`,
/// grant `LOCAL SERVICE` + `Authenticated Users` ACLs on the shared memory folder, and register COM.
#[cfg(windows)]
pub fn run_vcam_register_elevated() -> Result<(), String> {
    let src = locate_vcam_dll()
        .ok_or_else(|| "winglide_vcam.dll not found beside winglide.exe — reinstall WinGlide v0.9.0+".to_string())?;
    let src_str = src.display().to_string().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         New-Item -ItemType Directory -Force -Path '{VCAM_DIR}' | Out-Null; \
         Copy-Item -LiteralPath '{src_str}' -Destination '{VCAM_DLL_DST}' -Force; \
         icacls '{VCAM_DIR}' /grant '*S-1-5-18:(OI)(CI)F' /grant '*S-1-5-19:(OI)(CI)M' /grant '*S-1-5-11:(OI)(CI)M' /grant '*S-1-5-32-545:(OI)(CI)RX' /T | Out-Null; \
         $p = Start-Process -FilePath 'regsvr32.exe' -ArgumentList '/s', '\"{VCAM_DLL_DST}\"' -Wait -PassThru; \
         if ($p.ExitCode -ne 0) {{ exit $p.ExitCode }}"
    );
    let utf16_bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&utf16_bytes);
    let launcher = format!(
        "Start-Process -FilePath 'powershell.exe' -Verb RunAs -WindowStyle Hidden -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-EncodedCommand','{encoded}'"
    );
    use std::os::windows::process::CommandExt;
    std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &launcher])
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| format!("Could not open Windows elevation prompt: {e}"))?;
    Ok(())
}

#[cfg(not(windows))]
pub fn run_vcam_register_elevated() -> Result<(), String> {
    Err("Virtual Camera is supported on Windows 11 only.".into())
}

/// Open the built-in Windows Camera app so the user can test "WinGlide Camera" in 1 click.
#[cfg(windows)]
pub fn open_windows_camera_app() {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("cmd.exe")
        .args(["/C", "start", "", "microsoft.windows.camera:"])
        .creation_flags(0x0800_0000)
        .spawn();
}

#[cfg(not(windows))]
pub fn open_windows_camera_app() {}

/// Enumerate physical webcams via Media Foundation (excluding IR cameras and WinGlide's own virtual cam).
#[cfg(windows)]
pub fn enumerate_cameras() -> CameraInventory {
    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MFCreateAttributes,
        MFEnumDeviceSources,
    };
    use windows::Win32::System::Com::{
        COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree,
    };

    ensure_mf_started();
    let mut devices = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut attrs = None;
        if MFCreateAttributes(&mut attrs, 1).is_ok()
            && let Some(attrs) = attrs
            && attrs
                .SetGUID(
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                )
                .is_ok()
        {
            let mut raw_list: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            if MFEnumDeviceSources(&attrs, &mut raw_list, &mut count).is_ok() && !raw_list.is_null()
            {
                let slice = std::slice::from_raw_parts(raw_list, count as usize);
                for item in slice {
                    if let Some(act) = item {
                        let friendly = get_mf_string(act, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME);
                        let symlink = get_mf_string(
                            act,
                            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                        );
                        let low = friendly.to_ascii_lowercase();
                        // Never capture our own virtual camera or Windows Hello IR sensors!
                        if !friendly.is_empty()
                            && !symlink.is_empty()
                            && !low.contains("winglide")
                            && !low.contains(" ir ")
                            && !low.ends_with(" ir")
                            && !low.contains("infrared")
                        {
                            devices.push(CameraDevice {
                                friendly_name: friendly,
                                symbolic_link: symlink,
                            });
                        }
                    }
                }
                for item in slice {
                    // Drop the COM pointers inside the CoTaskMem array before freeing the array.
                    std::ptr::drop_in_place(item as *const Option<IMFActivate> as *mut Option<IMFActivate>);
                }
                CoTaskMemFree(Some(raw_list as *const _));
            }
        }
    }

    CameraInventory {
        devices,
        vcam_registered: is_vcam_registered(),
        vcam_dll_available: locate_vcam_dll().is_some(),
    }
}

#[cfg(not(windows))]
pub fn enumerate_cameras() -> CameraInventory {
    CameraInventory::default()
}

#[cfg(windows)]
unsafe fn get_mf_string(
    attrs: &windows::Win32::Media::MediaFoundation::IMFActivate,
    key: &windows::core::GUID,
) -> String {
    use windows::Win32::System::Com::CoTaskMemFree;
    let mut pwstr = windows::core::PWSTR::null();
    let mut len = 0u32;
    if unsafe { attrs.GetAllocatedString(key, &mut pwstr, &mut len) }.is_ok() && !pwstr.is_null() {
        let s = unsafe {
            let slice = std::slice::from_raw_parts(pwstr.0, len as usize);
            String::from_utf16_lossy(slice)
        };
        unsafe { CoTaskMemFree(Some(pwstr.0 as *const _)) };
        s
    } else {
        String::new()
    }
}

// =========================================================================
// Shared-Memory Frame Writer & Demand Reader (Receiver Side)
// =========================================================================

#[cfg(windows)]
pub struct FrameWriter {
    file: windows::Win32::Foundation::HANDLE,
    mapping: windows::Win32::Foundation::HANDLE,
    view: windows::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
}

#[cfg(windows)]
unsafe impl Send for FrameWriter {}

#[cfg(windows)]
impl FrameWriter {
    pub fn open_or_create() -> Result<Self, String> {
        use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_ALWAYS,
        };
        use windows::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MapViewOfFile, PAGE_READWRITE,
        };
        use windows::core::PCWSTR;

        let _ = std::fs::create_dir_all(VCAM_DIR);
        let wide: Vec<u16> = FRAME_FILE_PATH
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let size = std::mem::size_of::<FrameShm>() as u32;
        unsafe {
            let file = CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .map_err(|e| format!("open vcam_frame.bin: {e}"))?;
            if file == INVALID_HANDLE_VALUE {
                return Err("open vcam_frame.bin returned INVALID_HANDLE_VALUE".into());
            }
            let mapping = CreateFileMappingW(
                file,
                None,
                PAGE_READWRITE,
                0,
                size,
                PCWSTR::null(),
            )
            .map_err(|e| {
                let _ = CloseHandle(file);
                format!("map vcam_frame.bin: {e}")
            })?;
            let view = MapViewOfFile(mapping, FILE_MAP_WRITE | FILE_MAP_READ, 0, 0, size as usize);
            if view.Value.is_null() {
                let _ = CloseHandle(mapping);
                let _ = CloseHandle(file);
                return Err("MapViewOfFile(vcam_frame.bin) failed".into());
            }
            let shm = &*(view.Value as *const FrameShm);
            shm.magic.store(FRAME_MAGIC, Ordering::Release);
            shm.version.store(1, Ordering::Release);
            shm.width.store(CAM_WIDTH, Ordering::Release);
            shm.height.store(CAM_HEIGHT, Ordering::Release);
            Ok(Self {
                file,
                mapping,
                view,
            })
        }
    }

    /// Publishes an already decoded 1280x720 NV12 frame (a memcpy into the idle slot).
    pub fn publish_nv12(&mut self, nv12: &[u8]) {
        if nv12.len() < NV12_BYTES {
            return;
        }
        let shm = unsafe { &mut *(self.view.Value as *mut FrameShm) };
        let cur = (shm.active_slot.load(Ordering::Acquire) as usize) & 1;
        let next = cur ^ 1;
        shm.slots[next].copy_from_slice(&nv12[..NV12_BYTES]);
        shm.active_slot.store(next as u32, Ordering::Release);
        shm.timestamp_ms.store(unix_ms(), Ordering::Release);
        shm.seq.fetch_add(1, Ordering::AcqRel);
    }
}

#[cfg(windows)]
impl Drop for FrameWriter {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Memory::UnmapViewOfFile;
        unsafe {
            if !self.view.Value.is_null() {
                let shm = &*(self.view.Value as *const FrameShm);
                shm.timestamp_ms.store(0, Ordering::Release);
                let _ = UnmapViewOfFile(self.view);
            }
            if !self.mapping.is_invalid() {
                let _ = CloseHandle(self.mapping);
            }
            if !self.file.is_invalid() {
                let _ = CloseHandle(self.file);
            }
        }
    }
}

#[cfg(windows)]
pub struct DemandReader {
    file: windows::Win32::Foundation::HANDLE,
    mapping: windows::Win32::Foundation::HANDLE,
    view: windows::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
}

#[cfg(windows)]
unsafe impl Send for DemandReader {}

#[cfg(windows)]
impl DemandReader {
    pub fn open_or_create() -> Option<Self> {
        use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_ALWAYS,
        };
        use windows::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MapViewOfFile, PAGE_READWRITE,
        };
        use windows::core::PCWSTR;

        let _ = std::fs::create_dir_all(VCAM_DIR);
        let wide: Vec<u16> = DEMAND_FILE_PATH
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let size = std::mem::size_of::<DemandShm>() as u32;
        unsafe {
            let file = CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .ok()?;
            if file == INVALID_HANDLE_VALUE {
                return None;
            }
            let mapping =
                CreateFileMappingW(file, None, PAGE_READWRITE, 0, size, PCWSTR::null()).ok();
            let Some(mapping) = mapping else {
                let _ = CloseHandle(file);
                return None;
            };
            let view = MapViewOfFile(mapping, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, size as usize);
            if view.Value.is_null() {
                let _ = CloseHandle(mapping);
                let _ = CloseHandle(file);
                return None;
            }
            let shm = &*(view.Value as *const DemandShm);
            shm.magic.store(DEMAND_MAGIC, Ordering::Release);
            shm.active_streams.store(0, Ordering::Release);
            shm.last_sample_ms.store(0, Ordering::Release);
            Some(Self {
                file,
                mapping,
                view,
            })
        }
    }

    /// True while Zoom / Teams / Meet / Chrome / Windows Camera is pulling frames from our virtual
    /// camera. Judged from the last frame pulled only: the stream counter never falls if the
    /// camera service dies mid-stream, which left the sender's webcam light on.
    pub fn is_in_demand(&self) -> bool {
        let shm = unsafe { &*(self.view.Value as *const DemandShm) };
        if shm.magic.load(Ordering::Acquire) != DEMAND_MAGIC {
            return false;
        }
        crate::cam_pacing::watched(shm.last_sample_ms.load(Ordering::Acquire), unix_ms())
    }
}

#[cfg(windows)]
impl Drop for DemandReader {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Memory::UnmapViewOfFile;
        unsafe {
            if !self.view.Value.is_null() {
                let _ = UnmapViewOfFile(self.view);
            }
            if !self.mapping.is_invalid() {
                let _ = CloseHandle(self.mapping);
            }
            if !self.file.is_invalid() {
                let _ = CloseHandle(self.file);
            }
        }
    }
}

// =========================================================================
// Live Windows 11 Virtual Camera Session (`MFCreateVirtualCamera`)
// =========================================================================

#[cfg(windows)]
pub struct VirtualCameraSession {
    pub friendly_name: String,
    vcam: windows::Win32::Media::MediaFoundation::IMFVirtualCamera,
    writer: FrameWriter,
    demand: Option<DemandReader>,
    pub rx_frames: u64,
}

#[cfg(windows)]
unsafe impl Send for VirtualCameraSession {}

#[cfg(windows)]
impl VirtualCameraSession {
    pub fn start(peer_name: &str) -> Result<Self, String> {
        use windows::Win32::Media::MediaFoundation::{
            MFCreateVirtualCamera, MFVirtualCameraAccess_CurrentUser,
            MFVirtualCameraLifetime_Session, MFVirtualCameraType_SoftwareCameraSource,
        };
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        use windows::core::PCWSTR;

        if !is_vcam_registered() {
            return Err("Click Enable Virtual Camera once first to register WinGlide's camera driver".into());
        }
        ensure_mf_started();
        let writer = FrameWriter::open_or_create()?;
        let demand = DemandReader::open_or_create();
        let clean_peer = peer_name.trim();
        let friendly_name = if clean_peer.is_empty() {
            "WinGlide Camera".to_string()
        } else {
            format!("WinGlide Camera ({clean_peer})")
        };
        let name_w: Vec<u16> = friendly_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let clsid_w: Vec<u16> = VCAM_CLSID_STR
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let vcam = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let vc = MFCreateVirtualCamera(
                MFVirtualCameraType_SoftwareCameraSource,
                MFVirtualCameraLifetime_Session,
                MFVirtualCameraAccess_CurrentUser,
                PCWSTR(name_w.as_ptr()),
                PCWSTR(clsid_w.as_ptr()),
                None,
            )
            .map_err(|e| format!("MFCreateVirtualCamera failed: {e}"))?;
            vc.Start(None)
                .map_err(|e| format!("VirtualCamera::Start failed: {e}"))?;
            vc
        };

        Ok(Self {
            friendly_name,
            vcam,
            writer,
            demand,
            rx_frames: 0,
        })
    }

    pub fn is_in_demand(&self) -> bool {
        self.demand.as_ref().is_some_and(|d| d.is_in_demand())
    }

    /// Publishes a frame the caller already decoded, so the decode runs outside any lock.
    pub fn publish_nv12(&mut self, nv12: &[u8]) {
        self.writer.publish_nv12(nv12);
        self.rx_frames = self.rx_frames.wrapping_add(1);
    }
}

#[cfg(windows)]
impl Drop for VirtualCameraSession {
    fn drop(&mut self) {
        unsafe {
            let _ = self.vcam.Stop();
            let _ = self.vcam.Remove();
        }
    }
}

#[cfg(not(windows))]
pub struct VirtualCameraSession {
    pub friendly_name: String,
    pub rx_frames: u64,
}

#[cfg(not(windows))]
impl VirtualCameraSession {
    pub fn start(_peer_name: &str) -> Result<Self, String> {
        Err("Virtual Camera is supported on Windows 11 only.".into())
    }
    pub fn is_in_demand(&self) -> bool {
        false
    }
    pub fn publish_nv12(&mut self, _nv12: &[u8]) {}
}

// =========================================================================
// On-Demand Sender Webcam Capture (`IMFSourceReader` -> 720p30 JPEG)
// =========================================================================

pub struct CamCaptureStream {
    pub device_name: String,
    stop: Arc<AtomicBool>,
    pub tx_fps_x10: Arc<AtomicU32>,
    /// Set when the camera was unplugged or kept failing; the owner restarts the capture.
    failed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl CamCaptureStream {
    #[cfg(windows)]
    pub fn start<F>(preferred_symlink: &str, on_frame: F) -> Result<Self, String>
    where
        F: Fn(u32, u16, u16, Vec<u8>) + Send + 'static,
    {
        let inv = enumerate_cameras();
        let chosen = if !preferred_symlink.is_empty() && preferred_symlink != "default" {
            inv.devices
                .iter()
                .find(|d| d.symbolic_link == preferred_symlink || d.friendly_name == preferred_symlink)
                .or_else(|| inv.devices.first())
        } else {
            inv.devices.first()
        }
        .cloned()
        .ok_or_else(|| "No physical webcam found on this laptop".to_string())?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = Arc::clone(&stop);
        let fps_x10 = Arc::new(AtomicU32::new(0));
        let fps_t = Arc::clone(&fps_x10);
        let failed = Arc::new(AtomicBool::new(false));
        let failed_t = Arc::clone(&failed);
        let dev_name = chosen.friendly_name.clone();
        let sym = chosen.symbolic_link.clone();

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let handle = std::thread::Builder::new()
            .name("winglide-cam-tx".into())
            .spawn(move || {
                capture_thread_main(&sym, stop_t, fps_t, failed_t, ready_tx, on_frame);
            })
            .map_err(|e| format!("spawn camera thread: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(4)) {
            Ok(Ok(())) => Ok(Self {
                device_name: dev_name,
                stop,
                tx_fps_x10: fps_x10,
                failed,
                thread: Some(handle),
            }),
            Ok(Err(e)) => {
                stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err("Timed out opening webcam".into())
            }
        }
    }

    #[cfg(not(windows))]
    pub fn start<F>(_preferred_symlink: &str, _on_frame: F) -> Result<Self, String>
    where
        F: Fn(u32, u16, u16, Vec<u8>) + Send + 'static,
    {
        Err("Webcam capture is supported on Windows only.".into())
    }

    /// The camera was unplugged or kept failing: drop this capture and start a new one.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

impl Drop for CamCaptureStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

#[cfg(windows)]
fn capture_thread_main<F>(
    symbolic_link: &str,
    stop: Arc<AtomicBool>,
    fps_x10: Arc<AtomicU32>,
    failed: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<(), String>>,
    on_frame: F,
) where
    F: Fn(u32, u16, u16, Vec<u8>),
{
    use windows::Win32::Media::MediaFoundation::{
        IMFMediaSource, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_MT_DEFAULT_STRIDE,
        MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
        MFCreateAttributes, MFCreateDeviceSource, MFCreateMediaType,
        MFCreateSourceReaderFromMediaSource, MFMediaType_Video, MFVideoFormat_RGB32,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::core::PCWSTR;

    ensure_mf_started();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let init_res = (|| -> Result<
        (
            IMFMediaSource,
            windows::Win32::Media::MediaFoundation::IMFSourceReader,
            u32,
            u32,
            i32,
        ),
        String,
    > {
        unsafe {
            let mut src_attrs = None;
            MFCreateAttributes(&mut src_attrs, 2)
                .map_err(|e| format!("MFCreateAttributes: {e}"))?;
            let src_attrs = src_attrs.ok_or("null src_attrs")?;
            src_attrs
                .SetGUID(
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                )
                .map_err(|e| format!("SetGUID vidcap: {e}"))?;
            let sym_w: Vec<u16> = symbolic_link
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            src_attrs
                .SetString(
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                    PCWSTR(sym_w.as_ptr()),
                )
                .map_err(|e| format!("SetString symlink: {e}"))?;
            let source = MFCreateDeviceSource(&src_attrs)
                .map_err(|e| format!("Could not open webcam (busy in another app?): {e}"))?;

            let mut reader_attrs = None;
            MFCreateAttributes(&mut reader_attrs, 1)
                .map_err(|e| format!("reader attrs: {e}"))?;
            let reader_attrs = reader_attrs.ok_or("null reader_attrs")?;
            let _ = reader_attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
            let reader = MFCreateSourceReaderFromMediaSource(&source, &reader_attrs)
                .map_err(|e| format!("MFCreateSourceReader: {e}"))?;

            let stream_idx = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            // Step 1: pick the webcam's native 1280x720@30fps mode when available so the sensor/USB
            // bus streams true 720p30 instead of wasting USB bandwidth & CPU on 1080p/4K.
            let mut best_native: Option<(windows::Win32::Media::MediaFoundation::IMFMediaType, i64)> = None;
            for idx in 0..64u32 {
                let Ok(mt) = reader.GetNativeMediaType(stream_idx, idx) else {
                    break;
                };
                let Ok(packed_sz) = mt.GetUINT64(&MF_MT_FRAME_SIZE) else {
                    continue;
                };
                let nw = (packed_sz >> 32) as u32;
                let nh = (packed_sz & 0xFFFF_FFFF) as u32;
                if nw == CAM_WIDTH && nh == CAM_HEIGHT {
                    let fps = mt
                        .GetUINT64(&MF_MT_FRAME_RATE)
                        .ok()
                        .map(|r| {
                            let num = (r >> 32) as i64;
                            let den = (r & 0xFFFF_FFFF).max(1) as i64;
                            num / den
                        })
                        .unwrap_or(30);
                    let score = -(fps - CAM_FPS as i64).abs();
                    if best_native.as_ref().is_none_or(|(_, best)| score > *best) {
                        best_native = Some((mt, score));
                    }
                }
            }
            if let Some((native_720p, _)) = best_native {
                let _ = reader.SetCurrentMediaType(stream_idx, None, &native_720p);
            }

            // Step 2: ask MF Video Processor MFT to deliver RGB32 at the negotiated frame size.
            let target_mt = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType: {e}"))?;
            let _ = target_mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
            let _ = target_mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32);
            reader
                .SetCurrentMediaType(stream_idx, None, &target_mt)
                .map_err(|e| format!("SetCurrentMediaType(RGB32): {e}"))?;

            let cur_mt = reader
                .GetCurrentMediaType(stream_idx)
                .map_err(|e| format!("GetCurrentMediaType: {e}"))?;
            let packed_sz = cur_mt.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(((CAM_WIDTH as u64) << 32) | (CAM_HEIGHT as u64));
            let w = (packed_sz >> 32) as u32;
            let h = (packed_sz & 0xFFFF_FFFF) as u32;
            let stride = cur_mt
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|v| v as i32)
                .unwrap_or((w * 4) as i32);
            Ok((source, reader, w.max(160), h.max(120), stride))
        }
    })();

    let (source, reader, w, h, default_stride) = match init_res {
        Ok(v) => {
            let _ = ready_tx.send(Ok(()));
            v
        }
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            unsafe { CoUninitialize() };
            return;
        }
    };

    let stream_idx = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mut seq = 0u32;
    let enc_w = if w > CAM_WIDTH || h > CAM_HEIGHT {
        CAM_WIDTH
    } else {
        w
    };
    let enc_h = if w > CAM_WIDTH || h > CAM_HEIGHT {
        CAM_HEIGHT
    } else {
        h
    };
    let mut rgb_buf = vec![0u8; (enc_w as usize) * (enc_h as usize) * 3];
    let mut jpeg_buf = Vec::with_capacity(96 * 1024);
    let clock = Instant::now();
    let now_ms = || clock.elapsed().as_millis() as u64;
    let mut pacer = crate::cam_pacing::FramePacer::default();
    let mut watchdog = crate::cam_pacing::CaptureWatchdog::new(now_ms());
    let mut fps_win_start = Instant::now();
    let mut fps_win_frames = 0u32;

    while !stop.load(Ordering::Relaxed) {
        if watchdog.idle(now_ms()) {
            fps_x10.store(0, Ordering::Relaxed);
        }
        let mut flags = 0u32;
        let mut sample_opt = None;
        let hr = unsafe {
            reader.ReadSample(
                stream_idx,
                0,
                None,
                Some(&mut flags),
                None,
                Some(&mut sample_opt),
            )
        };
        if crate::cam_pacing::stream_ended(flags) {
            // Unplugged or ended: report it so the owner restarts the capture.
            failed.store(true, Ordering::Relaxed);
            break;
        }
        if hr.is_err() {
            if watchdog.error() {
                failed.store(true, Ordering::Relaxed);
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
            continue;
        }
        let Some(sample) = sample_opt else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        watchdog.frame(now_ms());
        // About 30 fps, timed from arrival: a 30 fps camera sends every frame.
        if !pacer.accept(now_ms()) {
            continue;
        }
        let Ok(buf) = (unsafe { sample.ConvertToContiguousBuffer() }) else {
            continue;
        };
        let mut ptr = std::ptr::null_mut();
        let mut cur_len = 0u32;
        if unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_err() || ptr.is_null() {
            continue;
        }
        let row_bytes = (w as usize) * 4;
        let abs_stride = default_stride.unsigned_abs() as usize;
        let stride = if abs_stride >= row_bytes {
            abs_stride
        } else {
            row_bytes
        };
        let bottom_up = default_stride < 0;
        let ok_copy = (cur_len as usize) >= stride * (h as usize);
        if ok_copy {
            let src = unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) };
            bgra_to_rgb24(
                src,
                w as usize,
                h as usize,
                stride,
                bottom_up,
                enc_w as usize,
                enc_h as usize,
                &mut rgb_buf,
            );
        }
        unsafe {
            let _ = buf.Unlock();
        }
        if !ok_copy {
            continue;
        }

        jpeg_buf.clear();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg_buf, 76);
        if enc
            .encode(&rgb_buf, enc_w, enc_h, image::ExtendedColorType::Rgb8)
            .is_ok()
            && !jpeg_buf.is_empty()
        {
            seq = seq.wrapping_add(1);
            on_frame(seq, enc_w as u16, enc_h as u16, jpeg_buf.clone());
            fps_win_frames += 1;
            if fps_win_start.elapsed() >= Duration::from_secs(1) {
                let secs = fps_win_start.elapsed().as_secs_f32().max(0.1);
                fps_x10.store(((fps_win_frames as f32 / secs) * 10.0) as u32, Ordering::Relaxed);
                fps_win_frames = 0;
                fps_win_start = Instant::now();
            }
        }
    }

    fps_x10.store(0, Ordering::Relaxed);
    drop(reader);
    unsafe {
        let _ = source.Shutdown();
        drop(source);
        CoUninitialize();
    }
}

// =========================================================================
// Fast Pure-Rust Pixel Conversion (BGRA -> RGB24, JPEG -> 1280x720 NV12)
// =========================================================================

pub fn bgra_to_rgb24(
    src: &[u8],
    sw: usize,
    sh: usize,
    stride: usize,
    bottom_up: bool,
    dw: usize,
    dh: usize,
    dst: &mut [u8],
) {
    if sw == dw && sh == dh {
        for y in 0..dh {
            let sy = if bottom_up { sh - 1 - y } else { y };
            let srow = &src[sy * stride..sy * stride + sw * 4];
            let drow = &mut dst[y * dw * 3..(y + 1) * dw * 3];
            for (px, out) in srow.chunks_exact(4).zip(drow.chunks_exact_mut(3)) {
                out[0] = px[2]; // R
                out[1] = px[1]; // G
                out[2] = px[0]; // B
            }
        }
    } else {
        for y in 0..dh {
            let src_y = (y * sh) / dh;
            let sy = if bottom_up { sh - 1 - src_y } else { src_y };
            let srow = &src[sy * stride..sy * stride + sw * 4];
            let drow = &mut dst[y * dw * 3..(y + 1) * dw * 3];
            for x in 0..dw {
                let sx = (x * sw) / dw;
                let si = sx * 4;
                let di = x * 3;
                drow[di] = srow[si + 2];
                drow[di + 1] = srow[si + 1];
                drow[di + 2] = srow[si];
            }
        }
    }
}

/// Decodes a JPEG frame and converts it into a 1280x720 NV12 frame (fast integer BT.601).
pub fn decode_jpeg_to_nv12(jpeg: &[u8], dst: &mut [u8]) -> bool {
    if dst.len() < NV12_BYTES {
        return false;
    }
    let Ok(img) = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg) else {
        return false;
    };
    let rgb = img.to_rgb8();
    let sw = rgb.width() as usize;
    let sh = rgb.height() as usize;
    if sw == 0 || sh == 0 {
        return false;
    }
    rgb24_to_nv12_720p(rgb.as_raw(), sw, sh, dst);
    true
}

pub fn rgb24_to_nv12_720p(src: &[u8], sw: usize, sh: usize, dst: &mut [u8]) {
    let dw = CAM_WIDTH as usize;
    let dh = CAM_HEIGHT as usize;
    let y_len = dw * dh;
    let (y_plane, uv_plane) = dst[..NV12_BYTES].split_at_mut(y_len);

    if sw == dw && sh == dh {
        // Fast 1:1 path (zero scaling math)
        for y in 0..dh {
            let srow = &src[y * dw * 3..(y + 1) * dw * 3];
            let yrow = &mut y_plane[y * dw..(y + 1) * dw];
            for (x, px) in srow.chunks_exact(3).enumerate() {
                let (r, g, b) = (px[0] as i32, px[1] as i32, px[2] as i32);
                yrow[x] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(16, 235) as u8;
            }
            if y % 2 == 0 {
                let srow1 = &src[(y + 1) * dw * 3..(y + 2) * dw * 3];
                let uvrow = &mut uv_plane[(y / 2) * dw..(y / 2 + 1) * dw];
                for x in (0..dw).step_by(2) {
                    let i0 = x * 3;
                    let i1 = (x + 1) * 3;
                    let r = (srow[i0] as i32
                        + srow[i1] as i32
                        + srow1[i0] as i32
                        + srow1[i1] as i32)
                        >> 2;
                    let g = (srow[i0 + 1] as i32
                        + srow[i1 + 1] as i32
                        + srow1[i0 + 1] as i32
                        + srow1[i1 + 1] as i32)
                        >> 2;
                    let b = (srow[i0 + 2] as i32
                        + srow[i1 + 2] as i32
                        + srow1[i0 + 2] as i32
                        + srow1[i1 + 2] as i32)
                        >> 2;
                    uvrow[x] =
                        (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
                    uvrow[x + 1] =
                        (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
                }
            }
        }
    } else {
        // Nearest-neighbor resize into 1280x720 NV12 for non-720p webcams
        for y in 0..dh {
            let sy = (y * sh) / dh;
            let srow = &src[sy * sw * 3..(sy + 1) * sw * 3];
            let yrow = &mut y_plane[y * dw..(y + 1) * dw];
            for x in 0..dw {
                let sx = (x * sw) / dw;
                let i = sx * 3;
                let (r, g, b) = (srow[i] as i32, srow[i + 1] as i32, srow[i + 2] as i32);
                yrow[x] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(16, 235) as u8;
            }
            if y % 2 == 0 {
                let uvrow = &mut uv_plane[(y / 2) * dw..(y / 2 + 1) * dw];
                for x in (0..dw).step_by(2) {
                    let sx = (x * sw) / dw;
                    let i = sx * 3;
                    let (r, g, b) = (srow[i] as i32, srow[i + 1] as i32, srow[i + 2] as i32);
                    uvrow[x] =
                        (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
                    uvrow[x + 1] =
                        (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_encode_and_nv12_decode_720p_roundtrip() {
        let w = CAM_WIDTH as usize;
        let h = CAM_HEIGHT as usize;
        let mut rgb = vec![0u8; w * h * 3];
        // Fill with a bright cyan/blue gradient (R=40, G=180, B=240)
        for px in rgb.chunks_exact_mut(3) {
            px[0] = 40;
            px[1] = 180;
            px[2] = 240;
        }
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 78)
            .encode(&rgb, CAM_WIDTH, CAM_HEIGHT, image::ExtendedColorType::Rgb8)
            .expect("jpeg encode");
        assert!(jpeg.len() > 200 && jpeg.len() < 150_000);

        let mut nv12 = vec![0u8; NV12_BYTES];
        assert!(decode_jpeg_to_nv12(&jpeg, &mut nv12));
        // Expected BT.601 Y ≈ 140, U ≈ 177, V ≈ 60
        let y_mid = nv12[(h / 2) * w + (w / 2)];
        let u_mid = nv12[w * h + (h / 4) * w + (w / 2)];
        let v_mid = nv12[w * h + (h / 4) * w + (w / 2) + 1];
        assert!((125..=155).contains(&y_mid), "unexpected Y={y_mid}");
        assert!((160..=195).contains(&u_mid), "unexpected U={u_mid}");
        assert!((45..=80).contains(&v_mid), "unexpected V={v_mid}");
    }
}
