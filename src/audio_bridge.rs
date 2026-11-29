//! Low-latency 24 kHz mono WASAPI microphone sharing across paired Windows laptops.
//!
//! - Captures this laptop's microphone via `cpal`, mixes to mono, resamples cleanly to 24 kHz,
//!   and emits 20 ms (`480`-sample `i16`) frames only while active (`FollowCursor` or `AlwaysStream`).
//! - On the receiving laptop, automatically detects Virtual Microphone Cables (`VB-Audio Virtual Cable`
//!   `"CABLE Input"`, `"VoiceMeeter"`, `"Virtual Audio"`, `"Steam Streaming Microphone"`) so Zoom,
//!   Teams, Discord, Meet, and Voicebar can select the shared mic as a native Windows recording device —
//!   or falls back cleanly to the default speakers/headphones with a 75 ms drift-capped jitter ring.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub const VOICE_SAMPLE_RATE: u32 = 24_000;
/// 20 ms frame at 24 kHz = 480 samples (960 bytes PCM — < 0.01 ms on LAN).
pub const FRAME_SAMPLES: usize = 480;

const VIRTUAL_CABLE_KEYWORDS: &[&str] = &[
    "cable input",
    "cable output",
    "winglide mic",
    "vb-audio",
    "voicemeeter",
    "virtual audio",
    "virtual cable",
    "steam streaming microphone",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureEndpointInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_virtual_cable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioInventory {
    pub input_devices: Vec<String>,
    pub output_devices: Vec<String>,
    pub detected_virtual_cable: Option<String>,
    pub capture_endpoints: Vec<CaptureEndpointInfo>,
    pub default_mic_id: Option<String>,
    pub default_mic_name: String,
    pub virtual_mic_capture_id: Option<String>,
    pub virtual_mic_capture_name: Option<String>,
    pub virtual_mic_is_default: bool,
}

pub fn probe_audio_inventory() -> AudioInventory {
    let host = cpal::default_host();
    let input_devices: Vec<String> = host
        .input_devices()
        .map(|it| it.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default();
    let output_devices: Vec<String> = host
        .output_devices()
        .map(|it| it.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default();
    let detected_virtual_cable = output_devices
        .iter()
        .find(|name| is_virtual_cable_name(name))
        .cloned();

    let mut inv = AudioInventory {
        input_devices,
        output_devices,
        detected_virtual_cable,
        ..Default::default()
    };
    populate_windows_capture_endpoints(&mut inv);
    inv
}

pub fn is_virtual_cable_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    VIRTUAL_CABLE_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

/// Stateful streaming linear resampler from `in_rate` Hz -> `out_rate` Hz mono.
pub struct LinearResampler {
    step: f64,
    pos: f64,
    last_sample: f32,
    initialized: bool,
}

impl LinearResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            step: in_rate.max(1) as f64 / out_rate.max(1) as f64,
            pos: 0.0,
            last_sample: 0.0,
            initialized: false,
        }
    }

    pub fn process(&mut self, mono: &[f32], out: &mut Vec<f32>) {
        out.clear();
        if mono.is_empty() {
            return;
        }
        if (self.step - 1.0).abs() < 1e-6 {
            out.extend_from_slice(mono);
            return;
        }
        if !self.initialized {
            self.last_sample = mono[0];
            self.initialized = true;
        }
        let len = mono.len() as f64;
        while self.pos < len {
            let idx = self.pos.floor() as isize;
            let frac = (self.pos - idx as f64) as f32;
            let s0 = if idx < 0 {
                self.last_sample
            } else {
                mono[idx as usize]
            };
            let s1 = if (idx + 1) as usize >= mono.len() {
                mono[mono.len() - 1]
            } else {
                mono[(idx + 1) as usize]
            };
            out.push((s0 + (s1 - s0) * frac).clamp(-1.0, 1.0));
            self.pos += self.step;
        }
        self.pos -= len;
        self.last_sample = mono[mono.len() - 1];
    }
}

fn compute_level_pct(samples: &[f32]) -> u32 {
    if samples.is_empty() {
        return 0;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    let rms = (sum_sq / samples.len() as f32).sqrt();
    ((rms * 6.5).powf(0.72).clamp(0.0, 1.0) * 100.0).round() as u32
}

/// Captures this laptop's microphone and emits 20 ms (`480` samples @ 24 kHz) `i16` frames.
pub struct MicCaptureStream {
    _stream: Stream,
    pub device_name: String,
    #[allow(dead_code)]
    pub active_gate: Arc<AtomicBool>,
    pub tx_level_pct: Arc<AtomicU32>,
}

impl MicCaptureStream {
    pub fn start<F>(preferred_device: &str, on_frame: F) -> Result<Self, String>
    where
        F: FnMut(Vec<i16>) + Send + 'static,
    {
        let host = cpal::default_host();
        let pick_physical_input = || {
            host.input_devices().ok().and_then(|mut it| {
                it.find(|d| d.name().ok().is_some_and(|n| !is_virtual_cable_name(&n)))
            })
        };
        let device: Device = if !preferred_device.is_empty() && preferred_device != "default" {
            host.input_devices()
                .ok()
                .and_then(|mut it| {
                    it.find(|d| {
                        d.name()
                            .ok()
                            .is_some_and(|n| n == preferred_device && !is_virtual_cable_name(&n))
                    })
                })
                .or_else(pick_physical_input)
        } else {
            host.default_input_device()
                .filter(|d| d.name().ok().is_some_and(|n| !is_virtual_cable_name(&n)))
                .or_else(pick_physical_input)
        }
        .ok_or_else(|| {
            "No physical microphone found on this laptop (virtual audio cables are excluded to prevent loopback echo)".to_string()
        })?;

        let device_name = device
            .name()
            .unwrap_or_else(|_| "Default Microphone".into());
        let supported = device
            .default_input_config()
            .map_err(|e| format!("Microphone config error: {e}"))?;
        let sample_format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let channels = config.channels.max(1) as usize;
        let in_rate = config.sample_rate.0;

        let active_gate = Arc::new(AtomicBool::new(true));
        let gate = Arc::clone(&active_gate);
        let tx_level_pct = Arc::new(AtomicU32::new(0));
        let lvl = Arc::clone(&tx_level_pct);

        let make_processor = move |mut emit: F| {
            let mut resampler = LinearResampler::new(in_rate, VOICE_SAMPLE_RATE);
            let mut mono = Vec::with_capacity(1024);
            let mut resampled = Vec::with_capacity(1024);
            let mut accum: Vec<i16> = Vec::with_capacity(FRAME_SAMPLES * 2);

            move |mono_chunk: &[f32]| {
                if !gate.load(Ordering::Relaxed) {
                    lvl.store(0, Ordering::Relaxed);
                    accum.clear();
                    return;
                }
                mono.clear();
                mono.extend_from_slice(mono_chunk);
                resampler.process(&mono, &mut resampled);
                lvl.store(compute_level_pct(&resampled), Ordering::Relaxed);
                for &s in &resampled {
                    let q = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                    accum.push(q);
                }
                while accum.len() >= FRAME_SAMPLES {
                    let frame: Vec<i16> = accum.drain(..FRAME_SAMPLES).collect();
                    emit(frame);
                }
            }
        };

        let err_fn = |_e| {};
        let stream = match sample_format {
            SampleFormat::F32 => {
                let mut proc = make_processor(on_frame);
                let mut tmp = Vec::with_capacity(1024);
                device.build_input_stream(
                    &config,
                    move |data: &[f32], _| {
                        tmp.clear();
                        if channels == 1 {
                            tmp.extend_from_slice(data);
                        } else {
                            for fr in data.chunks(channels) {
                                let sum: f32 = fr.iter().copied().sum();
                                tmp.push(sum / fr.len() as f32);
                            }
                        }
                        proc(&tmp);
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::I16 => {
                let mut proc = make_processor(on_frame);
                let mut tmp = Vec::with_capacity(1024);
                device.build_input_stream(
                    &config,
                    move |data: &[i16], _| {
                        tmp.clear();
                        for fr in data.chunks(channels) {
                            let sum: f32 = fr.iter().map(|&s| s as f32 / 32768.0).sum();
                            tmp.push(sum / fr.len() as f32);
                        }
                        proc(&tmp);
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::U16 => {
                let mut proc = make_processor(on_frame);
                let mut tmp = Vec::with_capacity(1024);
                device.build_input_stream(
                    &config,
                    move |data: &[u16], _| {
                        tmp.clear();
                        for fr in data.chunks(channels) {
                            let sum: f32 = fr.iter().map(|&s| (s as f32 / 32768.0) - 1.0).sum();
                            tmp.push(sum / fr.len() as f32);
                        }
                        proc(&tmp);
                    },
                    err_fn,
                    None,
                )
            }
            other => return Err(format!("Unsupported mic format: {other:?}")),
        }
        .map_err(|e| format!("Failed to open microphone: {e}"))?;

        stream
            .play()
            .map_err(|e| format!("Failed to start microphone: {e}"))?;

        Ok(Self {
            _stream: stream,
            device_name,
            active_gate,
            tx_level_pct,
        })
    }
}

/// Adaptive drift-capped playout ring buffer at the output device's native sample rate.
pub struct PlayoutJitterRing {
    queue: VecDeque<f32>,
    max_samples: usize,
    resampler: LinearResampler,
    scratch_in: Vec<f32>,
    scratch_out: Vec<f32>,
}

impl PlayoutJitterRing {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        // Hard cap at 75 ms so remote voice NEVER drifts or lags behind real time!
        let max_samples = ((out_rate as usize) * 75) / 1000;
        Self {
            queue: VecDeque::with_capacity(max_samples * 2),
            max_samples: max_samples.max(960),
            resampler: LinearResampler::new(in_rate, out_rate),
            scratch_in: Vec::with_capacity(1024),
            scratch_out: Vec::with_capacity(2048),
        }
    }

    pub fn push_pcm_i16(&mut self, in_rate: u32, out_rate: u32, samples: &[i16]) -> u32 {
        if samples.is_empty() {
            return 0;
        }
        let expected_step = in_rate.max(1) as f64 / out_rate.max(1) as f64;
        if (self.resampler.step - expected_step).abs() > 1e-4 {
            self.resampler = LinearResampler::new(in_rate, out_rate);
        }
        self.scratch_in.clear();
        self.scratch_in
            .extend(samples.iter().map(|&s| s as f32 / 32768.0));
        let lvl = compute_level_pct(&self.scratch_in);
        self.resampler
            .process(&self.scratch_in, &mut self.scratch_out);
        if self.queue.len() + self.scratch_out.len() > self.max_samples {
            let excess = (self.queue.len() + self.scratch_out.len()) - self.max_samples;
            let drop_n = excess.min(self.queue.len());
            self.queue.drain(..drop_n);
        }
        self.queue.extend(self.scratch_out.iter().copied());
        lvl
    }

    pub fn pop_mono(&mut self) -> f32 {
        self.queue.pop_front().unwrap_or(0.0)
    }
}

/// Plays incoming remote microphone frames into a Virtual Audio Cable (if present / selected)
/// or this laptop's default output device.
pub struct MicPlayoutStream {
    _stream: Stream,
    pub sink_name: String,
    pub is_virtual_cable: bool,
    out_rate: u32,
    ring: Arc<Mutex<PlayoutJitterRing>>,
    pub rx_level_pct: Arc<AtomicU32>,
}

impl MicPlayoutStream {
    /// `target_mode`:
    /// - `"auto"` (default): STRICTLY routes into a Virtual Microphone Cable (`CABLE Input`, `VoiceMeeter`, …).
    ///   NEVER falls back to physical laptop speakers — completely eliminating live desk acoustic echo / Larsen howl!
    /// - `"headphones_monitor"`: explicit manual opt-in to monitor on default output when wearing wired/BT headphones.
    pub fn start(target_mode: &str) -> Result<Self, String> {
        let host = cpal::default_host();
        let chosen: Option<Device> = match target_mode {
            "headphones_monitor" => host.default_output_device(),
            "" | "auto" | "virtual" | "speakers" => host
                .output_devices()
                .ok()
                .and_then(|mut it| {
                    it.find(|d| d.name().ok().is_some_and(|n| is_virtual_cable_name(&n)))
                }),
            exact => host.output_devices().ok().and_then(|mut it| {
                it.find(|d| d.name().ok().as_deref() == Some(exact))
            }),
        };

        let device = chosen.ok_or_else(|| {
            "No Virtual Microphone Cable installed yet (speaker playback disabled to prevent live echo)".to_string()
        })?;
        let sink_name = device
            .name()
            .unwrap_or_else(|_| "Default Audio Output".into());
        let is_virtual_cable = is_virtual_cable_name(&sink_name);

        let supported = device
            .default_output_config()
            .map_err(|e| format!("Audio output config error: {e}"))?;
        let sample_format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let channels = config.channels.max(1) as usize;
        let out_rate = config.sample_rate.0;

        let ring = Arc::new(Mutex::new(PlayoutJitterRing::new(
            VOICE_SAMPLE_RATE,
            out_rate,
        )));
        let ring_cb = Arc::clone(&ring);
        let rx_level_pct = Arc::new(AtomicU32::new(0));

        let err_fn = |_e| {};
        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                &config,
                move |out: &mut [f32], _| {
                    if let Ok(mut r) = ring_cb.lock() {
                        for frame in out.chunks_mut(channels) {
                            let s = r.pop_mono();
                            frame.fill(s);
                        }
                    } else {
                        out.fill(0.0);
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                &config,
                move |out: &mut [i16], _| {
                    if let Ok(mut r) = ring_cb.lock() {
                        for frame in out.chunks_mut(channels) {
                            let s = (r.pop_mono().clamp(-1.0, 1.0) * 32767.0) as i16;
                            frame.fill(s);
                        }
                    } else {
                        out.fill(0);
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                &config,
                move |out: &mut [u16], _| {
                    if let Ok(mut r) = ring_cb.lock() {
                        for frame in out.chunks_mut(channels) {
                            let s = ((r.pop_mono().clamp(-1.0, 1.0) + 1.0) * 32767.0) as u16;
                            frame.fill(s);
                        }
                    } else {
                        out.fill(32768);
                    }
                },
                err_fn,
                None,
            ),
            other => return Err(format!("Unsupported output sample format: {other:?}")),
        }
        .map_err(|e| format!("Failed to open audio output: {e}"))?;

        stream
            .play()
            .map_err(|e| format!("Failed to start audio output: {e}"))?;

        Ok(Self {
            _stream: stream,
            sink_name,
            is_virtual_cable,
            out_rate,
            ring,
            rx_level_pct,
        })
    }

    pub fn push_remote_frame(&self, sample_rate: u32, samples: &[i16]) {
        if let Ok(mut r) = self.ring.lock() {
            let lvl = r.push_pcm_i16(sample_rate, self.out_rate, samples);
            self.rx_level_pct.store(lvl, Ordering::Relaxed);
        }
    }
}

// =========================================================================
// Windows Control Panel (`mmsys.cpl`) Endpoint Discovery, Default Mic
// Switcher (`CPolicyConfigClient` COM), & Named Shared Mic Provisioning
// =========================================================================

#[cfg(windows)]
fn populate_windows_capture_endpoints(inv: &mut AudioInventory) {
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eConsole, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    };

    let mut default_id = String::new();
    let mut default_render_id = String::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)
        {
            if let Ok(def_dev) = enumerator.GetDefaultAudioEndpoint(eCapture, eConsole)
                && let Ok(pwstr) = def_dev.GetId()
            {
                default_id = pwstr.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pwstr.0 as *const _));
            }
            if let Ok(def_out) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)
                && let Ok(pwstr) = def_out.GetId()
            {
                default_render_id = pwstr.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pwstr.0 as *const _));
            }
        }
    }
    // If VB-Cable installation hijacked Windows Default Playback Speaker to `CABLE Input`,
    // automatically restore the user's real physical Speakers so system audio stays clean!
    restore_physical_speaker_if_vcable_hijacked(&default_render_id);

    let endpoints = read_active_mmdevice_captures_from_registry(&default_id);
    for ep in &endpoints {
        if ep.is_default {
            inv.default_mic_id = Some(ep.id.clone());
            inv.default_mic_name = ep.name.clone();
        }
        if ep.is_virtual_cable && inv.virtual_mic_capture_id.is_none() {
            inv.virtual_mic_capture_id = Some(ep.id.clone());
            inv.virtual_mic_capture_name = Some(ep.name.clone());
            inv.virtual_mic_is_default = ep.is_default;
        }
    }
    if inv.default_mic_name.is_empty()
        && let Some(first) = inv.input_devices.first()
    {
        inv.default_mic_name = first.clone();
    }
    inv.capture_endpoints = endpoints;
}

#[cfg(not(windows))]
fn populate_windows_capture_endpoints(_inv: &mut AudioInventory) {}

#[cfg(windows)]
fn restore_physical_speaker_if_vcable_hijacked(default_render_id: &str) {
    if default_render_id.is_empty() {
        return;
    }
    let render_eps = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
        "{0.0.0.00000000}",
        default_render_id,
    );
    let default_is_vcable = render_eps
        .iter()
        .any(|ep| ep.is_default && ep.is_virtual_cable);
    if default_is_vcable
        && let Some(real_spk) = render_eps.iter().find(|ep| !ep.is_virtual_cable)
    {
        let _ = set_windows_default_microphone(&real_spk.id);
    }
}

#[cfg(windows)]
fn read_active_mmdevice_captures_from_registry(default_id: &str) -> Vec<CaptureEndpointInfo> {
    read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture",
        "{0.0.1.00000000}",
        default_id,
    )
}

#[cfg(windows)]
fn read_active_mmdevice_branch_from_registry(
    reg_branch: &str,
    prefix: &str,
    default_id: &str,
) -> Vec<CaptureEndpointInfo> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_SZ, RegCloseKey, RegEnumKeyExW,
        RegOpenKeyExW, RegQueryValueExW,
    };

    fn wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn query_sz(hkey: HKEY, val_name: &str) -> Option<String> {
        unsafe {
            let vn = wide_nul(val_name);
            let mut ty: u32 = 0;
            let mut cb: u32 = 0;
            if RegQueryValueExW(hkey, vn.as_ptr(), std::ptr::null(), &mut ty, std::ptr::null_mut(), &mut cb) != 0
                || ty != REG_SZ
                || !(2..=1024).contains(&cb)
            {
                return None;
            }
            let mut buf = vec![0u16; (cb as usize) / 2 + 1];
            if RegQueryValueExW(
                hkey,
                vn.as_ptr(),
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut cb,
            ) != 0
            {
                return None;
            }
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
            (!s.is_empty()).then_some(s)
        }
    }

    let mut out = Vec::new();
    let base_path = wide_nul(reg_branch);
    unsafe {
        let mut root_key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, base_path.as_ptr(), 0, KEY_READ, &mut root_key) != 0 {
            return out;
        }
        let mut idx = 0u32;
        loop {
            let mut sub_buf = [0u16; 96];
            let mut sub_len = sub_buf.len() as u32;
            let rc = RegEnumKeyExW(
                root_key,
                idx,
                sub_buf.as_mut_ptr(),
                &mut sub_len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if rc != 0 {
                break;
            }
            idx += 1;
            let guid_str = String::from_utf16_lossy(&sub_buf[..sub_len as usize]);
            let mut ep_key: HKEY = std::ptr::null_mut();
            let sub_w = wide_nul(&guid_str);
            if RegOpenKeyExW(root_key, sub_w.as_ptr(), 0, KEY_READ, &mut ep_key) == 0 {
                let mut state: u32 = 0;
                let mut st_ty: u32 = 0;
                let mut st_cb = std::mem::size_of::<u32>() as u32;
                let st_name = wide_nul("DeviceState");
                let ok_state = RegQueryValueExW(
                    ep_key,
                    st_name.as_ptr(),
                    std::ptr::null(),
                    &mut st_ty,
                    &mut state as *mut u32 as *mut u8,
                    &mut st_cb,
                ) == 0
                    && st_ty == REG_DWORD
                    && state == 1;

                if ok_state {
                    let mut prop_key: HKEY = std::ptr::null_mut();
                    let prop_w = wide_nul("Properties");
                    if RegOpenKeyExW(ep_key, prop_w.as_ptr(), 0, KEY_READ, &mut prop_key) == 0 {
                        let desc = query_sz(prop_key, "{a45c254e-df1c-4efd-8020-67d146a850e0},2")
                            .unwrap_or_else(|| "Microphone".into());
                        let iface = query_sz(prop_key, "{b3f8fa53-0004-438e-9003-51a46e139bfc},6")
                            .unwrap_or_default();
                        RegCloseKey(prop_key);

                        let full_name = if iface.is_empty() || desc.contains(&iface) {
                            desc.clone()
                        } else {
                            format!("{desc} ({iface})")
                        };
                        let full_id = format!("{prefix}.{guid_str}");
                        let is_default = !default_id.is_empty()
                            && full_id.eq_ignore_ascii_case(default_id);
                        let is_virtual_cable = is_virtual_cable_name(&full_name);
                        out.push(CaptureEndpointInfo {
                            id: full_id,
                            name: full_name,
                            is_default,
                            is_virtual_cable,
                        });
                    }
                }
                RegCloseKey(ep_key);
            }
        }
        RegCloseKey(root_key);
    }
    out
}

/// Switch Windows' Default Recording & Communications Microphone in `mmsys.cpl` with ZERO admin prompt
/// via COM `CPolicyConfigClient` (`IPolicyConfig::SetDefaultEndpoint`).
#[cfg(windows)]
pub fn set_windows_default_microphone(endpoint_id: &str) -> Result<(), String> {
    use std::ffi::c_void;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::core::{GUID, HRESULT, IUnknown, Interface, PCWSTR};

    #[repr(C)]
    struct IPolicyConfigVtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_mix_format: usize,
        get_device_format: usize,
        reset_device_format: usize,
        set_device_format: usize,
        get_processing_period: usize,
        set_processing_period: usize,
        get_share_mode: usize,
        set_share_mode: usize,
        get_property_value: usize,
        set_property_value: usize,
        set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT,
    }

    const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IID_POLICY_CONFIG_WIN10: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
    const IID_POLICY_CONFIG_VISTA: GUID = GUID::from_u128(0x568b9108_44bf_40b4_9006_86afe5b5a620);

    if endpoint_id.trim().is_empty() {
        return Err("Empty microphone endpoint ID".into());
    }
    let wide_id: Vec<u16> = endpoint_id.encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let unk: IUnknown = CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)
            .map_err(|e| format!("PolicyConfig unavailable: {e}"))?;

        let mut raw_ifc: *mut c_void = std::ptr::null_mut();
        let query = (**((unk.as_raw()) as *const *const IPolicyConfigVtbl)).query_interface;
        let mut hr = query(unk.as_raw(), &IID_POLICY_CONFIG_WIN10, &mut raw_ifc);
        if hr.is_err() || raw_ifc.is_null() {
            hr = query(unk.as_raw(), &IID_POLICY_CONFIG_VISTA, &mut raw_ifc);
        }
        if hr.is_err() || raw_ifc.is_null() {
            return Err("Could not bind IPolicyConfig interface".into());
        }

        let vtbl = &**(raw_ifc as *const *const IPolicyConfigVtbl);
        for role in [0i32, 1i32, 2i32] {
            let _ = (vtbl.set_default_endpoint)(raw_ifc, PCWSTR(wide_id.as_ptr()), role);
        }
        (vtbl.release)(raw_ifc);
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_windows_default_microphone(_endpoint_id: &str) -> Result<(), String> {
    Ok(())
}

/// Open Windows Sound Control Panel (`mmsys.cpl`) directly to the **Recording** tab!
#[cfg(windows)]
pub fn open_sound_control_panel_recording() {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("control.exe")
        .arg("mmsys.cpl,,1")
        .creation_flags(0x0800_0000)
        .spawn();
}

#[cfg(not(windows))]
pub fn open_sound_control_panel_recording() {}

/// Provision & dynamically label the shared virtual microphone in Windows Control Panel (`mmsys.cpl`)
/// as `"WinGlide Mic (<PeerComputerName>)"`:
/// - Downloads & silently installs the official Microsoft WHQL-signed VB-CABLE x64 driver
///   (`VBCABLE_Driver_Pack45.zip` -> `VBCABLE_Setup_x64.exe -i -h`) if no virtual cable is present,
/// - Updates `PKEY_Device_DeviceDesc` in `HKLM\...\MMDevices\Audio\Capture` so Control Panel, Settings,
///   Zoom, Teams, Discord & Voicebar show `"WinGlide Mic (<PeerComputerName>)"`,
/// - Restarts `Audiosrv` and opens `mmsys.cpl` directly on the Recording tab!
#[cfg(windows)]
pub fn provision_named_control_panel_mic(remote_computer_name: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let clean_peer: String = remote_computer_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .take(28)
        .collect();
    let label = if clean_peer.trim().is_empty() {
        "WinGlide Shared Mic".to_string()
    } else {
        format!("WinGlide Mic ({})", clean_peer.trim())
    };

    let ps_script = format!(
        concat!(
            "$ErrorActionPreference = 'Continue'; ",
            "$logFile = Join-Path $env:LOCALAPPDATA 'winglide\\mic-provision.log'; ",
            "New-Item -ItemType Directory -Force -Path (Split-Path $logFile) | Out-Null; ",
            "\"[$(Get-Date -Format o)] Starting Control Panel Mic Setup for '{label}'\" | Out-File -FilePath $logFile -Encoding utf8; ",
            "$capRoot = 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Capture'; ",
            "function Find-VirtualMic {{ ",
            "  Get-ChildItem $capRoot -ErrorAction SilentlyContinue | Where-Object {{ ",
            "    $p = Join-Path $_.PSPath 'Properties'; ",
            "    $s = (Get-ItemProperty -Path $_.PSPath -Name DeviceState -ErrorAction SilentlyContinue).DeviceState; ",
            "    $n1 = (Get-ItemProperty -Path $p -Name '{{b3f8fa53-0004-438e-9003-51a46e139bfc}},6' -ErrorAction SilentlyContinue).\"{{b3f8fa53-0004-438e-9003-51a46e139bfc}},6\"; ",
            "    $n2 = (Get-ItemProperty -Path $p -Name '{{a45c254e-df1c-4efd-8020-67d146a850e0}},2' -ErrorAction SilentlyContinue).\"{{a45c254e-df1c-4efd-8020-67d146a850e0}},2\"; ",
            "    ($s -eq 1) -and (($n1 -match 'VB-Audio|Virtual Cable|VoiceMeeter') -or ($n2 -match 'CABLE Output|WinGlide Mic')) ",
            "  }} | Select-Object -First 1 ",
            "}}; ",
            "$found = Find-VirtualMic; ",
            "if (-not $found) {{ ",
            "  $tmpDir = Join-Path $env:TEMP 'winglide-vbcable'; ",
            "  Remove-Item -Recurse -Force $tmpDir -ErrorAction SilentlyContinue; ",
            "  New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null; ",
            "  $zipPath = Join-Path $tmpDir 'vbcable.zip'; ",
            "  \"Downloading official WHQL VB-CABLE driver...\" | Out-File -FilePath $logFile -Append -Encoding utf8; ",
            "  [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; ",
            "  Invoke-WebRequest -Uri 'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip' -OutFile $zipPath -UseBasicParsing; ",
            "  Expand-Archive -Path $zipPath -DestinationPath $tmpDir -Force; ",
            "  $setupExe = Join-Path $tmpDir 'VBCABLE_Setup_x64.exe'; ",
            "  if (Test-Path $setupExe) {{ ",
            "    \"Installing VBCABLE_Setup_x64.exe -i -h ...\" | Out-File -FilePath $logFile -Append -Encoding utf8; ",
            "    $p = Start-Process -FilePath $setupExe -ArgumentList '-i','-h' -WorkingDirectory $tmpDir -Wait -PassThru; ",
            "    \"Installer exit code: $($p.ExitCode)\" | Out-File -FilePath $logFile -Append -Encoding utf8; ",
            "    for ($k = 0; $k -lt 12; $k++) {{ Start-Sleep -Milliseconds 600; $found = Find-VirtualMic; if ($found) {{ break }} }} ",
            "  }} ",
            "}}; ",
            "if ($found) {{ ",
            "  \"Renaming endpoint $($found.PSChildName) -> '{label}'\" | Out-File -FilePath $logFile -Append -Encoding utf8; ",
            "  $sub = $found.PSChildName + '\\Properties'; ",
            "  $regKey = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Capture\\' + $sub, [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree, [System.Security.AccessControl.RegistryRights]::TakeOwnership); ",
            "  if ($regKey) {{ $acl = $regKey.GetAccessControl(); $admin = [System.Security.Principal.NTAccount]'Administrators'; $acl.SetOwner($admin); $regKey.SetAccessControl($acl); $regKey.Close() }}; ",
            "  $regKey2 = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Capture\\' + $sub, [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree, [System.Security.AccessControl.RegistryRights]::ChangePermissions -bor [System.Security.AccessControl.RegistryRights]::ReadKey); ",
            "  if ($regKey2) {{ $acl2 = $regKey2.GetAccessControl(); $rule = New-Object System.Security.AccessControl.RegistryAccessRule('Administrators','FullControl','Allow'); $acl2.SetAccessRule($rule); $regKey2.SetAccessControl($acl2); $regKey2.Close() }}; ",
            "  Set-ItemProperty -Path (Join-Path $found.PSPath 'Properties') -Name '{{a45c254e-df1c-4efd-8020-67d146a850e0}},2' -Value '{label}'; ",
            "  Restart-Service Audiosrv -Force -ErrorAction SilentlyContinue; ",
            "  \"Provisioning succeeded!\" | Out-File -FilePath $logFile -Append -Encoding utf8 ",
            "}} else {{ ",
            "  \"Virtual mic endpoint still not found after install\" | Out-File -FilePath $logFile -Append -Encoding utf8 ",
            "}}; ",
            "Start-Process control.exe -ArgumentList 'mmsys.cpl,,1'"
        ),
        label = label
    );

    let script_path = std::env::temp_dir().join("winglide-provision-mic.ps1");
    std::fs::write(&script_path, ps_script).map_err(|e| format!("Failed to write setup script: {e}"))?;

    let launch_cmd = format!(
        "Start-Process powershell.exe -Verb RunAs -ArgumentList '-NoProfile -ExecutionPolicy Bypass -File \"{}\"'",
        script_path.display()
    );
    std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &launch_cmd])
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| format!("Failed to launch Control Panel mic setup: {e}"))?;

    Ok(label)
}

#[cfg(not(windows))]
pub fn provision_named_control_panel_mic(remote_computer_name: &str) -> Result<String, String> {
    Ok(format!("WinGlide Mic ({remote_computer_name})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_and_jitter_ring_bound_latency_to_75ms() {
        assert!(is_virtual_cable_name("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_virtual_cable_name("VoiceMeeter Aux Input"));
        assert!(!is_virtual_cable_name("Realtek High Definition Audio"));

        let mut ring = PlayoutJitterRing::new(24_000, 48_000);
        // Push 200 ms of 24 kHz sine/step audio (10 frames of 480 samples)
        let frame = vec![12000i16; 480];
        for _ in 0..10 {
            let lvl = ring.push_pcm_i16(24_000, 48_000, &frame);
            assert!(lvl > 0);
        }
        // 75 ms @ 48 kHz = 3600 samples max — proves zero unbounded voice lag!
        assert!(ring.queue.len() <= 3600);
        assert!((ring.pop_mono() - (12000.0 / 32768.0)).abs() < 0.02);
    }
}
