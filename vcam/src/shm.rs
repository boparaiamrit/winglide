//! Cross-session lock-free shared-memory bridge between unprivileged `winglide.exe` (Session 1)
//! and `winglide_vcam.dll` running inside Windows 11 Camera Frame Server (`svchost.exe`, Session 0).
//!
//! Uses memory-mapped files in `C:\ProgramData\WinGlide\` (kept resident in Windows Page Cache,
//! zero `SeCreateGlobalPrivilege` needed) with ACLs granting `LOCAL SERVICE` + `Authenticated Users`.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_ALWAYS, OPEN_EXISTING,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READONLY, PAGE_READWRITE, UnmapViewOfFile,
};
use windows_core::PCWSTR;

pub const FRAME_W: u32 = 1280;
pub const FRAME_H: u32 = 720;
pub const NV12_BYTES: usize = (FRAME_W as usize) * (FRAME_H as usize) * 3 / 2; // 1_382_400
pub const FRAME_MAGIC: u32 = 0x5747_5643; // "WGVC"
pub const DEMAND_MAGIC: u32 = 0x5747_5644; // "WGVD"

pub const FRAME_FILE_PATH: &str = r"C:\ProgramData\WinGlide\vcam_frame.bin";
pub const DEMAND_FILE_PATH: &str = r"C:\ProgramData\WinGlide\vcam_demand.bin";

#[repr(C)]
pub struct FrameShm {
    pub magic: AtomicU32,
    pub version: AtomicU32,
    pub width: AtomicU32,
    pub height: AtomicU32,
    pub seq: AtomicU64,
    pub active_slot: AtomicU32,
    pub _pad: AtomicU32,
    pub timestamp_ms: AtomicU64,
    pub _reserved: [u8; 24],
    pub slots: [[u8; NV12_BYTES]; 2],
}

#[repr(C)]
pub struct DemandShm {
    pub magic: AtomicU32,
    pub active_streams: AtomicU32,
    pub last_sample_ms: AtomicU64,
    pub _reserved: [u8; 48],
}

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub struct FrameReader {
    file: HANDLE,
    mapping: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

unsafe impl Send for FrameReader {}
unsafe impl Sync for FrameReader {}

impl FrameReader {
    pub fn try_open() -> Option<Self> {
        let wide = to_wide(FRAME_FILE_PATH);
        let size = std::mem::size_of::<FrameShm>();
        unsafe {
            let file = CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .ok()?;
            if file == INVALID_HANDLE_VALUE {
                return None;
            }
            let mapping = CreateFileMappingW(
                file,
                None,
                PAGE_READONLY,
                0,
                0,
                PCWSTR::null(),
            )
            .ok();
            let Some(mapping) = mapping else {
                let _ = CloseHandle(file);
                return None;
            };
            let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, size);
            if view.Value.is_null() {
                let _ = CloseHandle(mapping);
                let _ = CloseHandle(file);
                return None;
            }
            Some(Self {
                file,
                mapping,
                view,
            })
        }
    }

    /// Copies the latest NV12 frame into `dst` if written within the last 3.5 seconds.
    pub fn read_latest_nv12(&self, dst: &mut [u8]) -> bool {
        if dst.len() < NV12_BYTES {
            return false;
        }
        let shm = unsafe { &*(self.view.Value as *const FrameShm) };
        if shm.magic.load(Ordering::Acquire) != FRAME_MAGIC {
            return false;
        }
        let ts = shm.timestamp_ms.load(Ordering::Acquire);
        let now = unix_ms();
        if ts == 0 || now.saturating_sub(ts) > 3500 {
            return false;
        }
        let seq1 = shm.seq.load(Ordering::Acquire);
        if seq1 == 0 {
            return false;
        }
        let slot = (shm.active_slot.load(Ordering::Acquire) as usize) & 1;
        dst[..NV12_BYTES].copy_from_slice(&shm.slots[slot]);
        let seq2 = shm.seq.load(Ordering::Acquire);
        // If writer flipped mid-copy (extremely rare with double buffering), re-read once.
        if seq2 != seq1 {
            let slot2 = (shm.active_slot.load(Ordering::Acquire) as usize) & 1;
            dst[..NV12_BYTES].copy_from_slice(&shm.slots[slot2]);
        }
        true
    }
}

impl Drop for FrameReader {
    fn drop(&mut self) {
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

pub struct DemandWriter {
    file: HANDLE,
    mapping: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

unsafe impl Send for DemandWriter {}
unsafe impl Sync for DemandWriter {}

impl DemandWriter {
    pub fn try_open() -> Option<Self> {
        let wide = to_wide(DEMAND_FILE_PATH);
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
            let mapping = CreateFileMappingW(
                file,
                None,
                PAGE_READWRITE,
                0,
                size,
                PCWSTR::null(),
            )
            .ok();
            let Some(mapping) = mapping else {
                let _ = CloseHandle(file);
                return None;
            };
            let view = MapViewOfFile(mapping, FILE_MAP_WRITE | FILE_MAP_READ, 0, 0, size as usize);
            if view.Value.is_null() {
                let _ = CloseHandle(mapping);
                let _ = CloseHandle(file);
                return None;
            }
            let shm = &*(view.Value as *const DemandShm);
            shm.magic.store(DEMAND_MAGIC, Ordering::Release);
            Some(Self {
                file,
                mapping,
                view,
            })
        }
    }

    pub fn set_stream_active(&self, active: bool) {
        let shm = unsafe { &*(self.view.Value as *const DemandShm) };
        shm.magic.store(DEMAND_MAGIC, Ordering::Release);
        if active {
            shm.active_streams.fetch_add(1, Ordering::AcqRel);
            shm.last_sample_ms.store(unix_ms(), Ordering::Release);
        } else {
            let mut cur = shm.active_streams.load(Ordering::Acquire);
            while cur > 0 {
                match shm.active_streams.compare_exchange(
                    cur,
                    cur - 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break,
                    Err(next) => cur = next,
                }
            }
            if shm.active_streams.load(Ordering::Acquire) == 0 {
                shm.last_sample_ms.store(0, Ordering::Release);
            }
        }
    }

    pub fn touch_sample(&self) {
        let shm = unsafe { &*(self.view.Value as *const DemandShm) };
        shm.magic.store(DEMAND_MAGIC, Ordering::Release);
        shm.last_sample_ms.store(unix_ms(), Ordering::Release);
    }
}

impl Drop for DemandWriter {
    fn drop(&mut self) {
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

/// Generates a clean dark-slate NV12 standby frame with a subtle animated cyan accent bar
/// while waiting ~200 ms for the remote laptop's webcam LED to warm up.
pub fn fill_standby_nv12(dst: &mut [u8], frame_idx: u64) {
    let w = FRAME_W as usize;
    let h = FRAME_H as usize;
    let y_len = w * h;
    if dst.len() < NV12_BYTES {
        return;
    }
    let (y_plane, uv_plane) = dst[..NV12_BYTES].split_at_mut(y_len);
    // Dark slate background: Y=22, U=136, V=122
    y_plane.fill(22);
    for px in uv_plane.chunks_exact_mut(2) {
        px[0] = 136;
        px[1] = 122;
    }
    // Centered subtle animated progress pill (signals "Connecting to remote camera…")
    let bar_w = 240usize;
    let bar_x0 = (w - bar_w) / 2;
    let bar_y0 = h / 2 - 4;
    let pulse_x = bar_x0 + ((frame_idx as usize * 8) % (bar_w - 48));
    for y in bar_y0..(bar_y0 + 8) {
        let row = y * w;
        for x in bar_x0..(bar_x0 + bar_w) {
            let bright = x >= pulse_x && x < pulse_x + 48;
            y_plane[row + x] = if bright { 188 } else { 44 };
        }
        if y % 2 == 0 {
            let uv_row = (y / 2) * w;
            for x in (bar_x0..(bar_x0 + bar_w)).step_by(2) {
                let bright = x >= pulse_x && x < pulse_x + 48;
                uv_plane[uv_row + x] = if bright { 182 } else { 142 };
                uv_plane[uv_row + x + 1] = if bright { 92 } else { 120 };
            }
        }
    }
}
