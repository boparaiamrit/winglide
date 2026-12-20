//! Low-latency 24 kHz mono WASAPI microphone sharing across paired Windows laptops.
//!
//! - Captures this laptop's microphone via `cpal`, mixes to mono, resamples cleanly to 24 kHz,
//!   and emits 20 ms (`480`-sample `i16`) frames only while active (`FollowCursor` or `AlwaysStream`).
//! - On the receiving laptop, automatically detects Virtual Microphone Cables (`VB-Audio Virtual Cable`
//!   `"CABLE Input"`, `"VoiceMeeter"`, `"Virtual Audio Cable"`, `"Steam Streaming Microphone"`) so Zoom,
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
/// Shared Speaker: 48 kHz stereo, 5 ms per packet = 240 stereo frames (480 i16 = 960 bytes -> fits in 1 UDP packet!).
pub const SPEAKER_SAMPLE_RATE: u32 = 48_000;
pub const SPEAKER_CHANNELS: u8 = 2;
pub const SPEAKER_FRAME_FRAMES: usize = 240;

const VIRTUAL_CABLE_KEYWORDS: &[&str] = &[
    "cable input",
    "cable output",
    "cable in 16ch",
    "winglide audio bridge",
    "winglide internal audio pipe",
    "shared laptop microphone",
    "winglide mic",
    "winglide shared mic",
    "vb-audio",
    "voicemeeter",
    // Not the bare "virtual audio": that is in "SteelSeries Sonar Virtual Audio Device" and
    // "NVIDIA Virtual Audio Device", which people use as their real speakers (16 Dec 2026).
    "virtual audio cable",
    "virtual cable",
    "steam streaming microphone",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureEndpointInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_virtual_cable: bool,
    /// The VB-Cable endpoint WinGlide plays a peer's mic into (not Steam's or VoiceMeeter's).
    pub is_winglide_cable: bool,
    /// Any endpoint of the VB-Audio Virtual Cable driver WinGlide installs, under any name it
    /// has had (`audio_check::is_vb_cable_endpoint`). Only these are ever hidden, switched away
    /// from or set to full volume; `is_virtual_cable` also covers other vendors' devices.
    pub is_vb_cable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioInventory {
    pub input_devices: Vec<String>,
    pub output_devices: Vec<String>,
    pub physical_speakers: Vec<String>,
    pub default_speaker_id: Option<String>,
    pub default_speaker_name: String,
    pub detected_virtual_cable: Option<String>,
    pub capture_endpoints: Vec<CaptureEndpointInfo>,
    pub default_mic_id: Option<String>,
    /// Windows' default recording device for each role: console, multimedia, communications.
    pub default_mic_roles: crate::mic_default::MicRoles,
    pub default_mic_name: String,
    pub virtual_mic_capture_id: Option<String>,
    pub virtual_mic_capture_name: Option<String>,
    pub virtual_mic_is_default: bool,
}

pub fn probe_audio_inventory() -> AudioInventory {
    probe_audio_inventory_for_peer(None)
}

/// Capture devices, found without cpal's `input_devices()`: that asks Windows
/// `IsFormatSupported` about 65 times per device, and on Windows 11 build 26300 each call leaks
/// about two handles inside audiodg.exe for good (see `nothing_asks_windows_for_supported_formats`).
/// The default config is a single `GetMixFormat`, and it fails for a playback device.
pub fn input_devices_cheap(
    host: &cpal::Host,
) -> Result<std::vec::IntoIter<Device>, cpal::DevicesError> {
    Ok(host
        .devices()?
        .filter(|d| d.default_input_config().is_ok())
        .collect::<Vec<_>>()
        .into_iter())
}

/// Playback devices, found without cpal's `output_devices()` (see `input_devices_cheap`).
pub fn output_devices_cheap(
    host: &cpal::Host,
) -> Result<std::vec::IntoIter<Device>, cpal::DevicesError> {
    Ok(host
        .devices()?
        .filter(|d| d.default_output_config().is_ok())
        .collect::<Vec<_>>()
        .into_iter())
}

pub fn probe_audio_inventory_for_peer(peer_name: Option<&str>) -> AudioInventory {
    let host = cpal::default_host();
    let mut input_devices: Vec<String> = input_devices_cheap(&host)
        .map(|it| it.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default();
    let output_devices: Vec<String> = output_devices_cheap(&host)
        .map(|it| it.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default();
    let detected_virtual_cable = output_devices
        .iter()
        .find(|name| {
            let l = name.to_ascii_lowercase();
            (l.contains("cable input")
                || l.contains("winglide audio bridge")
                || l.contains("winglide internal audio pipe"))
                && !l.contains("16ch")
        })
        .or_else(|| output_devices.iter().find(|name| is_virtual_cable_name(name)))
        .cloned();

    let mut physical_speakers: Vec<String> = output_devices
        .iter()
        .filter(|name| !is_virtual_cable_name(name))
        .cloned()
        .collect();
    // Deduplicate & place crisp stereo USB/DAC/speakers ahead of Bluetooth Hands-Free HFP.
    input_devices.sort_by_key(|n| {
        let l = n.to_ascii_lowercase();
        (l.contains("hands-free") || l.contains("hf audio"), l)
    });
    input_devices.dedup();
    physical_speakers.sort_by_key(|n| {
        let l = n.to_ascii_lowercase();
        (l.contains("hands-free") || l.contains("hf audio"), l)
    });
    physical_speakers.dedup();
    let default_speaker_name = host
        .default_output_device()
        .and_then(|d| d.name().ok())
        .filter(|n| !is_virtual_cable_name(n))
        .or_else(|| physical_speakers.first().cloned())
        .unwrap_or_default();
    let default_mic_name = host
        .default_input_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default();

    let mut inv = AudioInventory {
        input_devices,
        output_devices,
        physical_speakers,
        default_speaker_name,
        default_mic_name,
        detected_virtual_cable,
        ..Default::default()
    };
    populate_windows_capture_endpoints(&mut inv, peer_name);
    inv
}

pub fn is_virtual_cable_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    VIRTUAL_CABLE_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

/// Splits an optional Windows PnP disambiguation prefix inside the parenthesized adapter name:
/// `"Speakers (2- Realtek(R) Audio)"` -> `(Some("2"), "speakers (realtek(r) audio)")`.
fn split_pnp_instance_prefix(name: &str) -> (Option<String>, String) {
    let trimmed = name.trim();
    if let Some(paren) = trimmed.find('(') {
        let after = &trimmed[paren + 1..];
        let digits_len = after.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len > 0 && after[digits_len..].starts_with("- ") {
            let num = after[..digits_len].to_string();
            let mut base = String::with_capacity(trimmed.len());
            base.push_str(&trimmed[..paren + 1]);
            base.push_str(&after[digits_len + 2..]);
            return (Some(num), base.to_ascii_lowercase());
        }
    }
    (None, trimmed.to_ascii_lowercase())
}

/// True when two Windows audio endpoint display names refer to the same underlying endpoint even
/// though `cpal` (`PKEY_Device_FriendlyName`) includes a dynamic PnP prefix like `"2- "` that the
/// raw `MMDevices` registry properties omit (e.g. `"Speakers (2- Realtek(R) Audio)"` vs
/// `"Speakers (Realtek(R) Audio)"`). Two distinct numbered instances (`"2- "` vs `"3- "`) remain
/// distinct (`false`).
pub fn same_audio_device_base_name(a: &str, b: &str) -> bool {
    let (na, ba) = split_pnp_instance_prefix(a);
    let (nb, bb) = split_pnp_instance_prefix(b);
    !ba.is_empty() && ba == bb && (na == nb || na.is_none() || nb.is_none())
}

/// Decides whether a stream opened for `"default"` needs to reopen because Windows switched its
/// default audio endpoint. Compares canonical Windows Core Audio endpoint IDs when available so
/// display-name differences between `cpal` and the `MMDevices` registry can never trigger an
/// infinite reopen storm.
pub fn default_endpoint_changed(
    configured_target: &str,
    opened_default_id: Option<&str>,
    current_default_id: Option<&str>,
    opened_device_name: &str,
    current_default_name: &str,
    skip_virtual_cable: bool,
) -> bool {
    if !configured_target.is_empty() && configured_target != "default" {
        return false;
    }
    if skip_virtual_cable
        && !current_default_name.is_empty()
        && is_virtual_cable_name(current_default_name)
    {
        return false;
    }
    if let (Some(opened), Some(current)) = (opened_default_id, current_default_id)
        && !opened.is_empty()
        && !current.is_empty()
    {
        return !opened.eq_ignore_ascii_case(current);
    }
    if current_default_name.is_empty() {
        return false;
    }
    !same_audio_device_base_name(opened_device_name, current_default_name)
}

#[cfg(windows)]
pub fn current_default_endpoint_id(capture: bool) -> Option<String> {
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eConsole, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    };

    let flow = if capture { eCapture } else { eRender };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let en = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_INPROC_SERVER,
        )
        .ok()?;
        let dev = en.GetDefaultAudioEndpoint(flow, eConsole).ok()?;
        let pw = dev.GetId().ok()?;
        let id = pw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(pw.0 as *const _));
        (!id.is_empty()).then_some(id)
    }
}

#[cfg(not(windows))]
pub fn current_default_endpoint_id(_capture: bool) -> Option<String> {
    None
}

pub use crate::voice_dsp::LinearResampler;
use crate::stream_health::{LevelMeter, StreamHealth};
use crate::voice_dsp::voice_level_pct as compute_level_pct;

/// The shared mic's playout buffer (pre-fill, fades, clock-drift correction): see `voice_dsp`.
pub type PlayoutJitterRing = crate::voice_dsp::VoiceJitterRing;

/// Captures this laptop's microphone and emits 20 ms (`480` samples @ 24 kHz) `i16` frames.
pub struct MicCaptureStream {
    _stream: Stream,
    pub device_name: String,
    /// Canonical Windows Core Audio endpoint ID (`eCapture / eConsole`) at open time when
    /// `preferred_device` is `"default"`, used to detect genuine default-mic switches without
    /// comparing `cpal` vs registry display names.
    pub opened_default_id: Option<String>,
    #[allow(dead_code)]
    pub active_gate: Arc<AtomicBool>,
    pub tx_level_pct: Arc<AtomicU32>,
    health: StreamHealth,
}

impl MicCaptureStream {
    pub fn start<F>(preferred_device: &str, on_frame: F) -> Result<Self, String>
    where
        F: FnMut(Vec<i16>) + Send + 'static,
    {
        let host = cpal::default_host();
        let wants_default = preferred_device.is_empty() || preferred_device == "default";
        let opened_default_id = if wants_default {
            current_default_endpoint_id(true)
        } else {
            None
        };
        let pick_physical_input = || {
            input_devices_cheap(&host).ok().and_then(|mut it| {
                it.find(|d| d.name().ok().is_some_and(|n| !is_virtual_cable_name(&n)))
            })
        };
        let device: Device = if !wants_default {
            let want_l = preferred_device.to_ascii_lowercase();
            let all_in: Vec<Device> = input_devices_cheap(&host)
                .map(|it| {
                    it.filter(|d| d.name().ok().is_some_and(|n| !is_virtual_cable_name(&n)))
                        .collect()
                })
                .unwrap_or_default();
            all_in
                .iter()
                .find(|d| d.name().ok().is_some_and(|n| n.eq_ignore_ascii_case(preferred_device)))
                .or_else(|| {
                    all_in.iter().find(|d| {
                        d.name()
                            .ok()
                            .is_some_and(|n| same_audio_device_base_name(&n, preferred_device))
                    })
                })
                .or_else(|| {
                    all_in.iter().find(|d| {
                        d.name()
                            .ok()
                            .is_some_and(|n| n.to_ascii_lowercase().contains(&want_l) || want_l.contains(&n.to_ascii_lowercase()))
                    })
                })
                .cloned()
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

        let health = StreamHealth::new();
        let err_fn = health.error_callback();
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
            opened_default_id,
            active_gate,
            tx_level_pct,
            health,
        })
    }

    /// The device went away or Windows Audio restarted: drop this stream and open a new one.
    pub fn failed(&self) -> bool {
        self.health.failed()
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
    /// Level of what is actually played (not of what arrives), so a dead stream reads zero.
    pub rx_level_pct: Arc<AtomicU32>,
    health: StreamHealth,
}

/// Picks the best Virtual Microphone Cable render candidate index given `(name, channels)` pairs.
/// Strictly prefers primary stereo (`<= 2ch`) endpoints (`CABLE Input` / `WinGlide Internal Audio
/// Pipe`) over `CABLE In 16ch` (`> 2ch`), even if both share the same display name.
fn select_vcable_candidate_index(candidates: &[(String, u16)]) -> Option<usize> {
    let is_primary = |n: &str| {
        let l = n.to_ascii_lowercase();
        (l.contains("cable input")
            || l.contains("winglide audio bridge")
            || l.contains("winglide internal audio pipe"))
            && !l.contains("16ch")
    };
    candidates
        .iter()
        .position(|(n, ch)| is_primary(n) && *ch > 0 && *ch <= 2)
        .or_else(|| {
            candidates.iter().position(|(n, ch)| {
                is_virtual_cable_name(n)
                    && !n.to_ascii_lowercase().contains("16ch")
                    && *ch > 0
                    && *ch <= 2
            })
        })
        .or_else(|| candidates.iter().position(|(n, _)| is_primary(n)))
        .or_else(|| {
            candidates
                .iter()
                .position(|(n, _)| is_virtual_cable_name(n) && !n.to_ascii_lowercase().contains("16ch"))
        })
        .or_else(|| candidates.iter().position(|(n, _)| is_virtual_cable_name(n)))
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
            "" | "auto" | "virtual" | "speakers" => {
                let all_out: Vec<Device> = output_devices_cheap(&host)
                    .map(|it| it.collect())
                    .unwrap_or_default();
                // Inspect each device's cheap mix-format channel count so a 16-channel `CABLE In 16ch`
                // endpoint is NEVER picked ahead of the 2-channel `CABLE Input` wired to `WinGlide Mic`,
                // even when both endpoints were renamed to `WinGlide Internal Audio Pipe`.
                let meta: Vec<(String, u16)> = all_out
                    .iter()
                    .map(|d| {
                        let name = d.name().unwrap_or_default();
                        let ch = d
                            .default_output_config()
                            .map(|c| c.channels())
                            .unwrap_or(0);
                        (name, ch)
                    })
                    .collect();
                select_vcable_candidate_index(&meta).and_then(|idx| all_out.into_iter().nth(idx))
            }
            exact => output_devices_cheap(&host).ok().and_then(|mut it| {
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
        if is_virtual_cable {
            // Ensure VB-Cable's render & capture endpoints are never left muted or at 0% volume
            // (which would otherwise make `WinGlide Mic` completely silent while RX shows active!).
            ensure_vcable_endpoints_unmuted_full_volume();
        }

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
        let meter = LevelMeter::voice();
        let rx_level_pct = meter.shared();
        let health = StreamHealth::new();

        let err_fn = health.error_callback();
        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                &config,
                move |out: &mut [f32], _| {
                    let (mut sum_sq, mut n) = (0.0f32, 0usize);
                    if let Ok(mut r) = ring_cb.lock() {
                        for frame in out.chunks_mut(channels) {
                            let s = r.pop_mono();
                            sum_sq += s * s;
                            n += 1;
                            frame.fill(s);
                        }
                    } else {
                        out.fill(0.0);
                    }
                    meter.observe_sum_sq(sum_sq, n);
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                &config,
                move |out: &mut [i16], _| {
                    let (mut sum_sq, mut n) = (0.0f32, 0usize);
                    if let Ok(mut r) = ring_cb.lock() {
                        for frame in out.chunks_mut(channels) {
                            let f = r.pop_mono().clamp(-1.0, 1.0);
                            sum_sq += f * f;
                            n += 1;
                            frame.fill((f * 32767.0) as i16);
                        }
                    } else {
                        out.fill(0);
                    }
                    meter.observe_sum_sq(sum_sq, n);
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                &config,
                move |out: &mut [u16], _| {
                    let (mut sum_sq, mut n) = (0.0f32, 0usize);
                    if let Ok(mut r) = ring_cb.lock() {
                        for frame in out.chunks_mut(channels) {
                            let f = r.pop_mono().clamp(-1.0, 1.0);
                            sum_sq += f * f;
                            n += 1;
                            frame.fill(((f + 1.0) * 32767.0) as u16);
                        }
                    } else {
                        out.fill(32768);
                    }
                    meter.observe_sum_sq(sum_sq, n);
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
            health,
        })
    }

    pub fn push_remote_frame(&self, sample_rate: u32, samples: &[i16]) {
        if let Ok(mut r) = self.ring.lock() {
            r.push_pcm_i16(sample_rate, self.out_rate, samples);
        }
    }

    /// The output device went away or Windows Audio restarted: drop this stream and reopen.
    pub fn failed(&self) -> bool {
        self.health.failed()
    }
}

// =========================================================================
// Shared Speaker Engine (48 kHz Stereo WASAPI Process Loopback -> Attached Speaker)
// =========================================================================

pub fn open_sound_control_panel_playback() {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("rundll32.exe")
            .args(["shell32.dll,Control_RunDLL", "mmsys.cpl,,0"])
            .creation_flags(0x0800_0000)
            .spawn();
    }
}

/// Keeps the sending laptop's default speaker muted while it streams to the other laptop's
/// speaker, so the sound is not heard twice, out of sync. `enforce` is called a few times a
/// second: a volume key or the Sound settings unmuting the speaker, or a new default speaker
/// (headphones plugged in), is muted again (see `speaker_mute::plan`). Only a speaker WinGlide
/// muted itself is unmuted, on stop or Drop (off / disconnect / pause / exit). Which one is also
/// kept in `speaker_mute::MARKER_FILE`, so a crash or kill mid-share is undone at the next start
/// (`recover_speaker_left_muted`).
#[cfg(windows)]
pub struct LocalSpeakerMuteGuard {
    /// The speaker WinGlide muted and must restore.
    endpoint_id: Option<String>,
    enumerator: Option<windows::Win32::Media::Audio::IMMDeviceEnumerator>,
}

#[cfg(windows)]
impl LocalSpeakerMuteGuard {
    pub fn new(mute_now: bool) -> Self {
        let mut g = Self {
            endpoint_id: None,
            enumerator: None,
        };
        if mute_now {
            g.enforce(true);
        }
        g
    }

    pub fn is_muted_by_us(&self) -> bool {
        self.endpoint_id.is_some()
    }

    /// Re-checks the default speaker and mutes, re-mutes or restores as the plan says.
    pub fn enforce(&mut self, want_mute: bool) {
        use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
        use windows::Win32::Media::Audio::{
            IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender,
        };
        use windows::Win32::System::Com::{
            CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance,
            CoInitializeEx, CoTaskMemFree,
        };
        use windows_core::{GUID, PCWSTR};

        unsafe {
            if self.enumerator.is_none() {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                self.enumerator = CoCreateInstance::<_, IMMDeviceEnumerator>(
                    &MMDeviceEnumerator,
                    None,
                    CLSCTX_INPROC_SERVER,
                )
                .ok();
            }
            let Some(enumerator) = self.enumerator.clone() else {
                return;
            };

            let mut default = None;
            for role in [
                eConsole,
                windows::Win32::Media::Audio::eMultimedia,
            ] {
                if let Some(found) = enumerator.GetDefaultAudioEndpoint(eRender, role).ok().and_then(
                    |dev| {
                        let pwstr = dev.GetId().ok()?;
                        let id = pwstr.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(pwstr.0 as *const _));
                        // Never mute a Virtual Cable (`CABLE Input` / `WinGlide Internal Audio Pipe`)
                        // if Windows briefly switches default output to it during VB-Cable setup!
                        if id.is_empty() || endpoint_is_vb_cable_by_id(&id) {
                            return None;
                        }
                        let vol = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()?;
                        let muted = vol.GetMute().ok()?.as_bool();
                        Some((id, vol, muted))
                    },
                ) {
                    default = Some(found);
                    break;
                }
            }

            let plan = crate::speaker_mute::plan(
                self.endpoint_id.as_deref(),
                default.as_ref().map(|(id, _, muted)| (id.as_str(), *muted)),
                want_mute,
            );

            if let Some(id) = plan.unmute {
                let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
                let unmuted = enumerator
                    .GetDevice(PCWSTR(wide.as_ptr()))
                    .and_then(|dev| dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None))
                    .and_then(|vol| vol.SetMute(false, &GUID::zeroed()))
                    .is_ok();
                self.endpoint_id = None;
                // A speaker that is gone (unplugged) keeps its marker, so the next start unmutes
                // it once it is back, unless another speaker is muted (and marked) below.
                if unmuted {
                    remove_speaker_marker();
                }
            }
            if let Some(id) = plan.mute
                && let Some((default_id, vol, _)) = default.as_ref()
                && *default_id == id
            {
                // Marker first: a crash between the two must never leave an unmarked mute.
                write_speaker_marker(&id);
                if vol.SetMute(true, &GUID::zeroed()).is_ok() {
                    self.endpoint_id = Some(id);
                } else {
                    remove_speaker_marker();
                }
            }
        }
    }
}

#[cfg(windows)]
impl Drop for LocalSpeakerMuteGuard {
    fn drop(&mut self) {
        self.enforce(false);
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn speaker_marker_path() -> std::path::PathBuf {
    crate::config::data_dir().join(crate::speaker_mute::MARKER_FILE)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn write_speaker_marker(endpoint_id: &str) {
    let path = speaker_marker_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, crate::speaker_mute::marker_text(endpoint_id));
}

#[cfg_attr(not(windows), allow(dead_code))]
fn remove_speaker_marker() {
    let _ = std::fs::remove_file(speaker_marker_path());
}

/// The speaker WinGlide has muted for a share right now, or left muted when it last stopped.
#[cfg_attr(not(windows), allow(dead_code))]
fn read_speaker_marker() -> Option<String> {
    std::fs::read_to_string(speaker_marker_path())
        .ok()
        .and_then(|t| crate::speaker_mute::parse_marker(&t))
}

/// Run once at start, before any share: unmutes a speaker WinGlide muted for a share and never
/// got to unmute (a crash, a kill, an update replacing the exe, Windows shutting down mid-share).
/// Returns a line for the log when there was a marker. `data_dir` is the mesh's own folder (the
/// settings file's), so the mesh tests, which run in temp folders, never touch this PC's marker.
#[cfg(windows)]
pub fn recover_speaker_left_muted(data_dir: &std::path::Path) -> Option<String> {
    use crate::speaker_mute::{Recovery, parse_marker, recover};
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{DEVICE_STATE_ACTIVE, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{
        CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows_core::{GUID, PCWSTR};

    let marker = data_dir.join(crate::speaker_mute::MARKER_FILE);
    let forget = || {
        let _ = std::fs::remove_file(&marker);
    };
    let text = std::fs::read_to_string(&marker).ok()?;
    let Some(id) = parse_marker(&text) else {
        forget();
        return Some("Removed an unreadable speaker marker".into());
    };
    let name = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
        "{0.0.0.00000000}",
        "",
    )
    .into_iter()
    .find(|e| e.id.eq_ignore_ascii_case(&id))
    .map(|e| e.name)
    .unwrap_or_else(|| "a speaker".into());
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        let vol = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_INPROC_SERVER,
        )
        .and_then(|en| en.GetDevice(PCWSTR(wide.as_ptr())))
        .ok()
        .filter(|dev| dev.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE))
        .and_then(|dev| dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok());
        let muted_now = vol
            .as_ref()
            .and_then(|v| v.GetMute().ok())
            .map(|m| m.as_bool());
        match recover(Some(&id), muted_now) {
            Recovery::Nothing => None,
            Recovery::Unmute(_) => {
                let ok = vol
                    .as_ref()
                    .is_some_and(|v| v.SetMute(false, &GUID::zeroed()).is_ok());
                if ok {
                    forget();
                    Some(format!(
                        "Unmuted '{name}': WinGlide had muted it for a share and stopped before unmuting it"
                    ))
                } else {
                    Some(format!(
                        "Could not unmute '{name}', which WinGlide muted for a share; use Unmute speaker"
                    ))
                }
            }
            Recovery::ForgetMarker => {
                forget();
                None
            }
            Recovery::KeepMarker => Some(
                "The speaker WinGlide muted for its last share is not connected; it is unmuted at the first start after it is back".into(),
            ),
        }
    }
}

#[cfg(not(windows))]
pub fn recover_speaker_left_muted(_data_dir: &std::path::Path) -> Option<String> {
    None
}

#[cfg(windows)]
#[windows_core::implement(
    windows::Win32::Media::Audio::IActivateAudioInterfaceCompletionHandler,
    windows::Win32::System::Com::IAgileObject
)]
struct LoopbackActivationHandler {
    done: Arc<(Mutex<Option<windows_core::Result<windows::Win32::Media::Audio::IAudioClient>>>, std::sync::Condvar)>,
}

#[cfg(windows)]
impl windows::Win32::System::Com::IAgileObject_Impl for LoopbackActivationHandler_Impl {}

#[cfg(windows)]
impl windows::Win32::Media::Audio::IActivateAudioInterfaceCompletionHandler_Impl
    for LoopbackActivationHandler_Impl
{
    fn ActivateCompleted(
        &self,
        activateoperation: windows_core::Ref<
            '_,
            windows::Win32::Media::Audio::IActivateAudioInterfaceAsyncOperation,
        >,
    ) -> windows_core::Result<()> {
        use windows::Win32::Media::Audio::IAudioClient;
        use windows_core::{HRESULT, Interface};

        let res = (|| -> windows_core::Result<IAudioClient> {
            let op = activateoperation.ok()?;
            let mut hr = HRESULT(0);
            let mut unk = None;
            unsafe {
                op.GetActivateResult(&mut hr, &mut unk)?;
            }
            hr.ok()?;
            let unk = unk.ok_or_else(|| windows_core::Error::from(windows::Win32::Foundation::E_POINTER))?;
            unk.cast::<IAudioClient>()
        })();
        let (lock, cv) = &*self.done;
        if let Ok(mut g) = lock.lock() {
            *g = Some(res);
            cv.notify_all();
        }
        Ok(())
    }
}

/// Captures ALL system audio playing on this laptop at 48 kHz Stereo (`i16` interleaved, 5 ms = 240
/// stereo frames per packet) using Windows 10/11 WASAPI Process Loopback (excluding WinGlide's own
/// PID to prevent feedback and tapping pre-endpoint so local mute never silences the stream!),
/// with automatic fallback to standard default-speaker WASAPI loopback.
pub struct SpeakerLoopbackStream {
    pub capture_mode: String,
    stop: Arc<AtomicBool>,
    mute_want: Arc<AtomicBool>,
    pub local_muted: Arc<AtomicBool>,
    pub tx_level_pct: Arc<AtomicU32>,
    health: StreamHealth,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SpeakerLoopbackStream {
    #[cfg(windows)]
    pub fn start<F>(mute_local: bool, on_frame: F) -> Result<Self, String>
    where
        F: Fn(u16, u8, u32, Vec<i16>) + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = Arc::clone(&stop);
        let mute_want = Arc::new(AtomicBool::new(mute_local));
        let mute_want_t = Arc::clone(&mute_want);
        let local_muted = Arc::new(AtomicBool::new(false));
        let local_muted_t = Arc::clone(&local_muted);
        let tx_level_pct = Arc::new(AtomicU32::new(0));
        let lvl_t = Arc::clone(&tx_level_pct);
        let health = StreamHealth::new();
        let health_t = health.clone();

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<String, String>>();
        let handle = std::thread::Builder::new()
            .name("winglide-spk-tx".into())
            .spawn(move || {
                speaker_loopback_thread(
                    stop_t,
                    mute_want_t,
                    local_muted_t,
                    lvl_t,
                    health_t,
                    ready_tx,
                    on_frame,
                );
            })
            .map_err(|e| format!("spawn speaker loopback thread: {e}"))?;

        match ready_rx.recv_timeout(std::time::Duration::from_secs(4)) {
            Ok(Ok(mode)) => Ok(Self {
                capture_mode: mode,
                stop,
                mute_want,
                local_muted,
                tx_level_pct,
                health,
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
                Err("Timed out starting speaker loopback capture".into())
            }
        }
    }

    #[cfg(not(windows))]
    pub fn start<F>(_mute_local: bool, _on_frame: F) -> Result<Self, String>
    where
        F: Fn(u16, u8, u32, Vec<i16>) + Send + 'static,
    {
        Err("Shared speaker loopback is supported on Windows only.".into())
    }

    pub fn set_mute_local(&self, mute: bool) {
        self.mute_want.store(mute, Ordering::Relaxed);
    }

    /// True when the WASAPI loopback capture client failed (e.g. Windows Audio restarted or
    /// the audio device invalidated), signalling the coordinator to reopen it cleanly.
    pub fn failed(&self) -> bool {
        self.health.failed()
    }
}

impl Drop for SpeakerLoopbackStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

#[cfg(windows)]
fn open_process_loopback_client() -> Result<(windows::Win32::Media::Audio::IAudioClient, String), String> {
    use std::mem::ManuallyDrop;
    use windows::Win32::Media::Audio::{
        AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
        AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
        ActivateAudioInterfaceAsync, IActivateAudioInterfaceCompletionHandler, IAudioClient,
        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    };
    use windows::Win32::System::Com::BLOB;
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Variant::VT_BLOB;
    use windows_core::Interface;

    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: std::process::id(),
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // Wrap in ManuallyDrop so PropVariantClear never tries to CoTaskMemFree our stack struct!
    let prop = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast::<u8>(),
                    },
                },
            }),
        },
    });

    let done = Arc::new((Mutex::new(None), std::sync::Condvar::new()));
    let handler: IActivateAudioInterfaceCompletionHandler = LoopbackActivationHandler {
        done: Arc::clone(&done),
    }
    .into();

    let _op = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*prop),
            &handler,
        )
        .map_err(|e| format!("ActivateAudioInterfaceAsync: {e}"))?
    };

    let (lock, cv) = &*done;
    let mut g = lock.lock().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while g.is_none() {
        let rem = deadline.saturating_duration_since(std::time::Instant::now());
        if rem.is_zero() {
            return Err("Timed out waiting for process loopback activation".into());
        }
        let (ng, _) = cv.wait_timeout(g, rem).unwrap();
        g = ng;
    }
    let client = g
        .take()
        .unwrap()
        .map_err(|e| format!("Process loopback activate result: {e}"))?;
    Ok((client, "Process Loopback · 48 kHz Stereo".into()))
}

#[cfg(windows)]
fn open_default_endpoint_loopback_client()
-> Result<(windows::Win32::Media::Audio::IAudioClient, String), String> {
    use windows::Win32::Media::Audio::{
        IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance};

    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
        let dev = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|e| format!("No default playback speaker: {e}"))?;
        let client: IAudioClient = dev
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("Activate IAudioClient: {e}"))?;
        Ok((client, "Speaker Loopback · 48 kHz Stereo".into()))
    }
}

#[cfg(windows)]
fn speaker_loopback_thread<F>(
    stop: Arc<AtomicBool>,
    mute_want: Arc<AtomicBool>,
    local_muted: Arc<AtomicBool>,
    tx_level_pct: Arc<AtomicU32>,
    health: StreamHealth,
    ready_tx: std::sync::mpsc::Sender<Result<String, String>>,
    on_frame: F,
) where
    F: Fn(u16, u8, u32, Vec<i16>),
{
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient,
        WAVE_FORMAT_PCM, WAVEFORMATEX,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let wfx = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: SPEAKER_CHANNELS as u16,
        nSamplesPerSec: SPEAKER_SAMPLE_RATE,
        nAvgBytesPerSec: SPEAKER_SAMPLE_RATE * (SPEAKER_CHANNELS as u32) * 2,
        nBlockAlign: (SPEAKER_CHANNELS as u16) * 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };

    let init_res = (|| -> Result<(windows::Win32::Media::Audio::IAudioClient, IAudioCaptureClient, String, bool), String> {
        // Prefer Windows 10/11 Process Loopback (captures pre-mute & excludes WinGlide's own PID!).
        if let Ok((client, mode)) = open_process_loopback_client() {
            let flags = AUDCLNT_STREAMFLAGS_LOOPBACK;
            if unsafe {
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    200_000, // 20 ms
                    0,
                    &wfx,
                    None,
                )
            }
            .is_ok()
                && let Ok(cap) = unsafe { client.GetService::<IAudioCaptureClient>() }
                && unsafe { client.Start() }.is_ok()
            {
                return Ok((client, cap, mode, true));
            }
        }
        // Fallback: standard default-endpoint loopback with Windows WASAPI autoconvert to 48k stereo PCM.
        let (client, mode) = open_default_endpoint_loopback_client()?;
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe {
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 200_000, 0, &wfx, None)
                .map_err(|e| format!("IAudioClient::Initialize(loopback): {e}"))?;
            let cap: IAudioCaptureClient = client
                .GetService()
                .map_err(|e| format!("GetService(IAudioCaptureClient): {e}"))?;
            client
                .Start()
                .map_err(|e| format!("IAudioClient::Start: {e}"))?;
            Ok((client, cap, mode, false))
        }
    })();

    let (client, cap, mode, _is_process_loopback) = match init_res {
        Ok(v) => {
            let _ = ready_tx.send(Ok(v.2.clone()));
            v
        }
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            unsafe { CoUninitialize() };
            return;
        }
    };
    let _ = mode;

    // Auto-mute local laptop speakers so only the other laptop's attached speaker plays!
    let mut mute_guard = LocalSpeakerMuteGuard::new(mute_want.load(Ordering::Relaxed));
    local_muted.store(mute_guard.is_muted_by_us(), Ordering::Relaxed);

    let frame_samples = SPEAKER_FRAME_FRAMES * (SPEAKER_CHANNELS as usize); // 480 i16
    let mut accum: Vec<i16> = Vec::with_capacity(frame_samples * 4);
    let mut seq = 0u32;
    let mut silent_packets = 0u32;

    let mut last_want = mute_want.load(Ordering::Relaxed);
    let mut last_enforce = std::time::Instant::now();
    let mut consecutive_errors = 0u32;
    'capture: while !stop.load(Ordering::Relaxed) {
        // Apply the live mute toggle at once, and re-check the local speaker 4x a second so a
        // volume key, the Sound settings or a new default speaker never plays in parallel.
        let want_mute = mute_want.load(Ordering::Relaxed);
        if want_mute != last_want
            || last_enforce.elapsed() >= std::time::Duration::from_millis(250)
        {
            mute_guard.enforce(want_mute);
            last_want = want_mute;
            last_enforce = std::time::Instant::now();
            local_muted.store(mute_guard.is_muted_by_us(), Ordering::Relaxed);
        }

        let mut got_any = false;
        loop {
            let pkt_frames = match unsafe { cap.GetNextPacketSize() } {
                Ok(n) => {
                    consecutive_errors = 0;
                    n
                }
                Err(_) => {
                    consecutive_errors = consecutive_errors.saturating_add(1);
                    if consecutive_errors >= 5 {
                        health.mark_failed();
                        break 'capture;
                    }
                    break;
                }
            };
            if pkt_frames == 0 {
                break;
            }
            got_any = true;
            let mut ptr = std::ptr::null_mut();
            let mut num_frames = 0u32;
            let mut flags = 0u32;
            if unsafe { cap.GetBuffer(&mut ptr, &mut num_frames, &mut flags, None, None) }.is_err()
            {
                consecutive_errors = consecutive_errors.saturating_add(1);
                if consecutive_errors >= 5 {
                    health.mark_failed();
                    break 'capture;
                }
                break;
            }
            consecutive_errors = 0;
            let n_samples = (num_frames as usize) * (SPEAKER_CHANNELS as usize);
            let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || ptr.is_null();
            if is_silent {
                accum.resize(accum.len() + n_samples, 0);
            } else {
                let slice =
                    unsafe { std::slice::from_raw_parts(ptr as *const i16, n_samples) };
                accum.extend_from_slice(slice);
            }
            unsafe {
                let _ = cap.ReleaseBuffer(num_frames);
            }

            while accum.len() >= frame_samples {
                let chunk: Vec<i16> = accum.drain(..frame_samples).collect();
                let mut peak = 0i32;
                let mut sum_sq = 0.0f64;
                for &s in &chunk {
                    let a = (s as i32).abs();
                    if a > peak {
                        peak = a;
                    }
                    let f = s as f64 / 32768.0;
                    sum_sq += f * f;
                }
                if peak <= 4 {
                    silent_packets = silent_packets.saturating_add(1);
                } else {
                    silent_packets = 0;
                }
                let rms = (sum_sq / chunk.len().max(1) as f64).sqrt() as f32;
                let pct = ((rms * 3.8).powf(0.68).clamp(0.0, 1.0) * 100.0).round() as u32;
                tx_level_pct.store(if peak <= 4 { 0 } else { pct }, Ordering::Relaxed);

                // Gate digital silence after 300 ms (60 x 5ms packets) -> 0 B/s idle bandwidth!
                if silent_packets <= 60 {
                    seq = seq.wrapping_add(1);
                    on_frame(
                        SPEAKER_SAMPLE_RATE as u16,
                        SPEAKER_CHANNELS,
                        seq,
                        chunk,
                    );
                }
            }
        }
        if !got_any {
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
    }

    tx_level_pct.store(0, Ordering::Relaxed);
    local_muted.store(false, Ordering::Relaxed);
    drop(mute_guard); // Always unmute local speaker cleanly BEFORE exit!
    unsafe {
        let _ = client.Stop();
        drop(cap);
        drop(client);
        CoUninitialize();
    }
}

/// Adaptive stereo jitter ring at the attached speaker's native sample rate (18 ms pre-fill on
/// startup/resume, 95 ms hard latency cap, zero-click fade-out on silence).
pub struct StereoPlayoutJitterRing {
    queue: VecDeque<(f32, f32)>,
    prebuffer_frames: usize,
    max_frames: usize,
    buffering: bool,
    resampler_l: LinearResampler,
    resampler_r: LinearResampler,
    scratch_in_l: Vec<f32>,
    scratch_in_r: Vec<f32>,
    scratch_out_l: Vec<f32>,
    scratch_out_r: Vec<f32>,
    last_l: f32,
    last_r: f32,
}

impl StereoPlayoutJitterRing {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let prebuffer_frames = (((out_rate as usize) * 18) / 1000).max(256);
        let max_frames = (((out_rate as usize) * 95) / 1000).max(prebuffer_frames * 2);
        Self {
            queue: VecDeque::with_capacity(max_frames * 2),
            prebuffer_frames,
            max_frames,
            buffering: true,
            resampler_l: LinearResampler::new(in_rate, out_rate),
            resampler_r: LinearResampler::new(in_rate, out_rate),
            scratch_in_l: Vec::with_capacity(512),
            scratch_in_r: Vec::with_capacity(512),
            scratch_out_l: Vec::with_capacity(1024),
            scratch_out_r: Vec::with_capacity(1024),
            last_l: 0.0,
            last_r: 0.0,
        }
    }

    pub fn push_pcm_i16(&mut self, in_rate: u32, channels: u8, out_rate: u32, samples: &[i16]) -> u32 {
        if samples.is_empty() {
            return 0;
        }
        let expected_step = in_rate.max(1) as f64 / out_rate.max(1) as f64;
        if (self.resampler_l.step - expected_step).abs() > 1e-4 {
            self.resampler_l = LinearResampler::new(in_rate, out_rate);
            self.resampler_r = LinearResampler::new(in_rate, out_rate);
        }
        self.scratch_in_l.clear();
        self.scratch_in_r.clear();
        let mut sum_sq = 0.0f64;
        let ch = channels.max(1) as usize;
        if ch == 1 {
            for &s in samples {
                let f = s as f32 / 32768.0;
                sum_sq += (f as f64) * (f as f64);
                self.scratch_in_l.push(f);
                self.scratch_in_r.push(f);
            }
        } else {
            for fr in samples.chunks_exact(ch) {
                let l = fr[0] as f32 / 32768.0;
                let r = fr[1] as f32 / 32768.0;
                sum_sq += (l as f64) * (l as f64) + (r as f64) * (r as f64);
                self.scratch_in_l.push(l);
                self.scratch_in_r.push(r);
            }
        }
        let rms = (sum_sq / samples.len().max(1) as f64).sqrt() as f32;
        let lvl = ((rms * 3.8).powf(0.68).clamp(0.0, 1.0) * 100.0).round() as u32;

        self.resampler_l
            .process(&self.scratch_in_l, &mut self.scratch_out_l);
        self.resampler_r
            .process(&self.scratch_in_r, &mut self.scratch_out_r);
        let n = self.scratch_out_l.len().min(self.scratch_out_r.len());
        if self.queue.len() + n > self.max_frames {
            let excess = (self.queue.len() + n) - self.max_frames;
            let drop_n = excess.min(self.queue.len());
            self.queue.drain(..drop_n);
        }
        for i in 0..n {
            self.queue
                .push_back((self.scratch_out_l[i], self.scratch_out_r[i]));
        }
        if self.buffering && self.queue.len() >= self.prebuffer_frames {
            self.buffering = false;
        }
        lvl
    }

    pub fn pop_stereo(&mut self) -> (f32, f32) {
        if self.buffering {
            self.last_l *= 0.92;
            self.last_r *= 0.92;
            return (self.last_l, self.last_r);
        }
        if let Some((l, r)) = self.queue.pop_front() {
            self.last_l = l;
            self.last_r = r;
            (l, r)
        } else {
            self.buffering = true;
            self.last_l *= 0.92;
            self.last_r *= 0.92;
            (self.last_l, self.last_r)
        }
    }
}

/// Plays incoming 48 kHz Stereo audio from a paired laptop straight into this laptop's attached
/// physical speaker (strictly excluding virtual mic cables so Shared Mic is never contaminated).
///
/// The underlying `cpal::Stream` lives on its own `winglide-spk-rx` thread so `SpeakerPlayoutStream`
/// is `Send`, opening/closing can happen off the hot mouse/Ethernet coordinator thread, and a slow
/// `audiodg.exe` can never stall cursor packets.
pub struct SpeakerPlayoutStream {
    stop_tx: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub sink_name: String,
    /// Canonical Windows Core Audio endpoint ID (`eRender / eConsole`) at open time when
    /// `preferred_speaker` is `"default"`, so default-speaker switches compare immutable IDs.
    pub opened_default_id: Option<String>,
    out_rate: u32,
    ring: Arc<Mutex<StereoPlayoutJitterRing>>,
    pub gain_pct: Arc<AtomicU32>,
    /// Level of what is actually played (not of what arrives), so a dead stream reads zero.
    pub rx_level_pct: Arc<AtomicU32>,
    health: StreamHealth,
}

type SpeakerRxReadyPayload = (
    String,
    Option<String>,
    u32,
    Arc<Mutex<StereoPlayoutJitterRing>>,
    Arc<AtomicU32>,
    Arc<AtomicU32>,
    StreamHealth,
);

impl SpeakerPlayoutStream {
    pub fn start(preferred_speaker: &str, initial_gain_pct: u16) -> Result<Self, String> {
        let pref = preferred_speaker.to_string();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let (ready_tx, ready_rx) =
            std::sync::mpsc::channel::<Result<SpeakerRxReadyPayload, String>>();

        let handle = std::thread::Builder::new()
            .name("winglide-spk-rx".into())
            .spawn(move || {
                match Self::open_on_current_thread(&pref, initial_gain_pct) {
                    Ok((stream, payload)) => {
                        if ready_tx.send(Ok(payload)).is_ok() {
                            // Park at 0% CPU until `SpeakerPlayoutStream` is dropped, then drop
                            // `cpal::Stream` cleanly on the exact thread that built it.
                            let _ = stop_rx.recv();
                        }
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| format!("spawn speaker playout thread: {e}"))?;

        match ready_rx.recv_timeout(std::time::Duration::from_secs(6)) {
            Ok(Ok((sink_name, opened_default_id, out_rate, ring, gain_pct, rx_level_pct, health))) => {
                Ok(Self {
                    stop_tx: Some(stop_tx),
                    thread: Some(handle),
                    sink_name,
                    opened_default_id,
                    out_rate,
                    ring,
                    gain_pct,
                    rx_level_pct,
                    health,
                })
            }
            Ok(Err(e)) => {
                drop(stop_tx);
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                // Don't block caller if Windows Audio is wedged; dropping stop_tx lets the thread
                // tear down the stream whenever `build_output_stream` eventually returns.
                drop(stop_tx);
                Err("Timed out starting speaker output".into())
            }
        }
    }

    fn open_on_current_thread(
        preferred_speaker: &str,
        initial_gain_pct: u16,
    ) -> Result<(Stream, SpeakerRxReadyPayload), String> {
        let host = cpal::default_host();
        let wants_default = preferred_speaker.is_empty() || preferred_speaker == "default";
        let opened_default_id = if wants_default {
            current_default_endpoint_id(false)
        } else {
            None
        };

        let pick_any_physical = || {
            output_devices_cheap(&host)
                .ok()
                .and_then(|mut it| {
                    it.find(|d| d.name().ok().is_some_and(|n| !is_virtual_cable_name(&n)))
                })
        };

        let device: Device = if wants_default {
            // Fast path: check Windows' default output device directly without probing every
            // audio device's mix format first.
            host.default_output_device()
                .filter(|d| d.name().ok().is_some_and(|n| !is_virtual_cable_name(&n)))
                .or_else(pick_any_physical)
        } else {
            let all_physical: Vec<Device> = output_devices_cheap(&host)
                .map(|it| {
                    it.filter(|d| d.name().ok().is_some_and(|n| !is_virtual_cable_name(&n)))
                        .collect()
                })
                .unwrap_or_default();
            let want_l = preferred_speaker.to_ascii_lowercase();
            all_physical
                .iter()
                .find(|d| d.name().ok().is_some_and(|n| n.eq_ignore_ascii_case(preferred_speaker)))
                .or_else(|| {
                    all_physical.iter().find(|d| {
                        d.name()
                            .ok()
                            .is_some_and(|n| same_audio_device_base_name(&n, preferred_speaker))
                    })
                })
                .or_else(|| {
                    all_physical.iter().find(|d| {
                        d.name().ok().is_some_and(|n| {
                            let nl = n.to_ascii_lowercase();
                            nl.contains(&want_l) || want_l.contains(&nl)
                        })
                    })
                })
                .cloned()
                .or_else(|| {
                    host.default_output_device()
                        .filter(|d| d.name().ok().is_some_and(|n| !is_virtual_cable_name(&n)))
                })
                .or_else(|| all_physical.into_iter().next())
        }
        .ok_or_else(|| "No physical speaker or headphones found on this laptop".to_string())?;

        let sink_name = device
            .name()
            .unwrap_or_else(|_| "Default Speaker".into());
        let supported = device
            .default_output_config()
            .map_err(|e| format!("Speaker output config error: {e}"))?;
        let sample_format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let channels = config.channels.max(1) as usize;
        let out_rate = config.sample_rate.0;

        let ring = Arc::new(Mutex::new(StereoPlayoutJitterRing::new(
            SPEAKER_SAMPLE_RATE,
            out_rate,
        )));
        let ring_cb = Arc::clone(&ring);
        let gain_pct = Arc::new(AtomicU32::new(initial_gain_pct.clamp(25, 150) as u32));
        let gain_cb = Arc::clone(&gain_pct);
        let meter = LevelMeter::speaker();
        let rx_level_pct = meter.shared();
        let health = StreamHealth::new();

        let err_fn = health.error_callback();
        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                &config,
                move |out: &mut [f32], _| {
                    let g = gain_cb.load(Ordering::Relaxed) as f32 / 100.0;
                    let (mut sum_sq, mut n) = (0.0f32, 0usize);
                    if let Ok(mut r) = ring_cb.lock() {
                        for frame in out.chunks_mut(channels) {
                            let (l, rr) = r.pop_stereo();
                            let (lf, rf) = ((l * g).clamp(-1.0, 1.0), (rr * g).clamp(-1.0, 1.0));
                            sum_sq += lf * lf + rf * rf;
                            n += 2;
                            let lg = (l * g).clamp(-1.0, 1.0);
                            let rg = (rr * g).clamp(-1.0, 1.0);
                            if channels == 1 {
                                frame[0] = (lg + rg) * 0.5;
                            } else {
                                frame[0] = lg;
                                frame[1] = rg;
                                for ch in frame.iter_mut().skip(2) {
                                    *ch = 0.0;
                                }
                            }
                        }
                    } else {
                        out.fill(0.0);
                    }
                    meter.observe_sum_sq(sum_sq, n);
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                &config,
                move |out: &mut [i16], _| {
                    let g = gain_cb.load(Ordering::Relaxed) as f32 / 100.0;
                    let (mut sum_sq, mut n) = (0.0f32, 0usize);
                    if let Ok(mut r) = ring_cb.lock() {
                        for frame in out.chunks_mut(channels) {
                            let (l, rr) = r.pop_stereo();
                            let (lf, rf) = ((l * g).clamp(-1.0, 1.0), (rr * g).clamp(-1.0, 1.0));
                            sum_sq += lf * lf + rf * rf;
                            n += 2;
                            let lg = ((l * g).clamp(-1.0, 1.0) * 32767.0) as i16;
                            let rg = ((rr * g).clamp(-1.0, 1.0) * 32767.0) as i16;
                            if channels == 1 {
                                frame[0] = ((lg as i32 + rg as i32) / 2) as i16;
                            } else {
                                frame[0] = lg;
                                frame[1] = rg;
                                for ch in frame.iter_mut().skip(2) {
                                    *ch = 0;
                                }
                            }
                        }
                    } else {
                        out.fill(0);
                    }
                    meter.observe_sum_sq(sum_sq, n);
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                &config,
                move |out: &mut [u16], _| {
                    let g = gain_cb.load(Ordering::Relaxed) as f32 / 100.0;
                    let (mut sum_sq, mut n) = (0.0f32, 0usize);
                    if let Ok(mut r) = ring_cb.lock() {
                        for frame in out.chunks_mut(channels) {
                            let (l, rr) = r.pop_stereo();
                            let (lf, rf) = ((l * g).clamp(-1.0, 1.0), (rr * g).clamp(-1.0, 1.0));
                            sum_sq += lf * lf + rf * rf;
                            n += 2;
                            let lg = (((l * g).clamp(-1.0, 1.0) + 1.0) * 32767.0) as u16;
                            let rg = (((rr * g).clamp(-1.0, 1.0) + 1.0) * 32767.0) as u16;
                            if channels == 1 {
                                frame[0] = ((lg as u32 + rg as u32) / 2) as u16;
                            } else {
                                frame[0] = lg;
                                frame[1] = rg;
                                for ch in frame.iter_mut().skip(2) {
                                    *ch = 32768;
                                }
                            }
                        }
                    } else {
                        out.fill(32768);
                    }
                    meter.observe_sum_sq(sum_sq, n);
                },
                err_fn,
                None,
            ),
            other => return Err(format!("Unsupported speaker format: {other:?}")),
        }
        .map_err(|e| format!("Failed to open speaker output: {e}"))?;

        stream
            .play()
            .map_err(|e| format!("Failed to start speaker output: {e}"))?;

        Ok((
            stream,
            (
                sink_name,
                opened_default_id,
                out_rate,
                ring,
                gain_pct,
                rx_level_pct,
                health,
            ),
        ))
    }

    pub fn push_remote_frame(&self, sample_rate: u32, channels: u8, samples: &[i16]) {
        if let Ok(mut r) = self.ring.lock() {
            r.push_pcm_i16(sample_rate, channels, self.out_rate, samples);
        }
    }

    /// The speaker went away or Windows Audio restarted: drop this stream and reopen.
    pub fn failed(&self) -> bool {
        self.health.failed()
    }

    pub fn set_gain_pct(&self, pct: u16) {
        self.gain_pct.store(pct.clamp(25, 150) as u32, Ordering::Relaxed);
    }
}

impl Drop for SpeakerPlayoutStream {
    fn drop(&mut self) {
        self.stop_tx.take();
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

// =========================================================================
// Windows Control Panel (`mmsys.cpl`) Endpoint Discovery, Default Mic
// Switcher (`CPolicyConfigClient` COM), & Named Shared Mic Provisioning
// =========================================================================

#[cfg(windows)]
fn populate_windows_capture_endpoints(inv: &mut AudioInventory, peer_name: Option<&str>) {
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eCommunications, eConsole, eMultimedia,
        eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    };

    let mut default_id = String::new();
    let mut render_roles = [String::new(), String::new(), String::new()];
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            for (idx, role) in [eConsole, eMultimedia, eCommunications]
                .into_iter()
                .enumerate()
            {
                if let Ok(def_dev) = enumerator.GetDefaultAudioEndpoint(eCapture, role)
                    && let Ok(pwstr) = def_dev.GetId()
                {
                    let id = pwstr.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pwstr.0 as *const _));
                    if idx == 0 {
                        default_id = id.clone();
                    }
                    inv.default_mic_roles[idx] = (!id.is_empty()).then_some(id);
                }
            }
            for (idx, role) in [eConsole, eMultimedia, eCommunications]
                .into_iter()
                .enumerate()
            {
                if let Ok(def_out) = enumerator.GetDefaultAudioEndpoint(eRender, role)
                    && let Ok(pwstr) = def_out.GetId()
                {
                    render_roles[idx] = pwstr.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pwstr.0 as *const _));
                }
            }
        }
    }
    // Restore physical Speakers if VB-Cable hijacked Default Output AND hide `CABLE In 16ch` clutter!
    restore_physical_speaker_if_vcable_hijacked(&render_roles);
    if let Some(live_render_id) = current_default_endpoint_id(false) {
        render_roles[0] = live_render_id;
    }
    inv.default_speaker_id = (!render_roles[0].is_empty()).then(|| render_roles[0].clone());

    let desired_title = peer_name
        .map(|raw| {
            raw.chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                .take(28)
                .collect::<String>()
        })
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!("WinGlide Mic ({})", s.trim()))
        .unwrap_or_else(|| "WinGlide Shared Mic".to_string());

    let mut endpoints = read_active_mmdevice_captures_from_registry(&default_id);
    // Rename only WinGlide's own cable endpoint, and only when the caller knows the peer's name:
    // scans without one used to rename it back to "WinGlide Shared Mic" every time.
    if peer_name.is_some() {
        for ep in endpoints.iter_mut().filter(|ep| ep.is_winglide_cable) {
            let expected_full = format!("{desired_title} (Shared Laptop Microphone)");
            if ep.name != expected_full
                && try_rename_endpoint_via_policy_config(
                    &ep.id,
                    &desired_title,
                    Some("Shared Laptop Microphone"),
                )
            {
                ep.name = expected_full;
            }
        }
    }

    for ep in &endpoints {
        if !ep.is_virtual_cable
            && !ep.name.is_empty()
            && !inv
                .input_devices
                .iter()
                .any(|d| same_audio_device_base_name(d, &ep.name))
        {
            inv.input_devices.push(ep.name.clone());
        }
        if ep.is_default {
            inv.default_mic_id = Some(ep.id.clone());
            // Keep cpal's exact `PKEY_Device_FriendlyName` (e.g. `Microphone Array (2- Realtek(R) Audio)`)
            // when the registry only differs by missing Windows' dynamic `"2- "` PnP prefix.
            if inv.default_mic_name.is_empty()
                || !same_audio_device_base_name(&inv.default_mic_name, &ep.name)
            {
                inv.default_mic_name = ep.name.clone();
            }
        }
    }
    // The WinGlide mic is WinGlide's own cable endpoint, the default one first if there are two.
    if let Some(ep) = endpoints
        .iter()
        .filter(|ep| ep.is_winglide_cable)
        .max_by_key(|ep| ep.is_default)
    {
        inv.virtual_mic_capture_id = Some(ep.id.clone());
        inv.virtual_mic_capture_name = Some(ep.name.clone());
        inv.virtual_mic_is_default = ep.is_default;
    }
    // Also union ALL active Windows Core Audio Render endpoints (Bluetooth A2DP/HFP, USB DAC,
    // HDMI monitors, speakers) so `cpal` never silently hides a Bluetooth speaker like Poly Sync!
    let render_eps = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
        "{0.0.0.00000000}",
        &render_roles[0],
    );
    for ep in &render_eps {
        if !ep.is_virtual_cable && !ep.name.is_empty() {
            if !inv
                .physical_speakers
                .iter()
                .any(|s| same_audio_device_base_name(s, &ep.name))
            {
                inv.physical_speakers.push(ep.name.clone());
            }
            if ep.is_default {
                inv.default_speaker_id = Some(ep.id.clone());
                // Preserve cpal's exact `PKEY_Device_FriendlyName` (e.g. `Speakers (2- Realtek(R) Audio)`)
                // instead of clobbering it with the registry name (`Speakers (Realtek(R) Audio)`).
                if inv.default_speaker_name.is_empty()
                    || !same_audio_device_base_name(&inv.default_speaker_name, &ep.name)
                {
                    inv.default_speaker_name = ep.name.clone();
                }
            }
        }
    }
    inv.input_devices.sort_by_key(|n| {
        let l = n.to_ascii_lowercase();
        (l.contains("hands-free") || l.contains("hf audio"), l)
    });
    inv.input_devices.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    inv.physical_speakers.sort_by_key(|n| {
        let l = n.to_ascii_lowercase();
        (l.contains("hands-free") || l.contains("hf audio"), l)
    });
    inv.physical_speakers
        .dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    if inv.default_mic_name.is_empty()
        && let Some(first) = inv.input_devices.first()
    {
        inv.default_mic_name = first.clone();
    }
    if inv.default_speaker_name.is_empty()
        && let Some(first) = inv.physical_speakers.first()
    {
        inv.default_speaker_name = first.clone();
    }
    inv.capture_endpoints = endpoints;
}

#[cfg(not(windows))]
fn populate_windows_capture_endpoints(_inv: &mut AudioInventory, _peer_name: Option<&str>) {}

/// Puts VB-Cable's playback endpoints right (`vb_pipes::plan`): `CABLE In 16ch` off, the pipe
/// WinGlide Mic hears through on, a pipe of another VB-Cable driver device off, and `CABLE Input`
/// given a name nobody mistakes for speakers. Only VB-Cable's own endpoints: until 16 Dec 2026 this
/// hid any virtual device with more than two channels, which took in SteelSeries Sonar and NVIDIA's.
/// Returns the names of the pipes it turned back on.
#[cfg(windows)]
fn tidy_vb_cable_pipes() -> Vec<String> {
    use crate::vb_pipes::{PipeKind, Shown, pipe_kind, plan};

    let mut pipes = read_vb_cable_render_pipes();
    for ep in &mut pipes {
        if ep.shown == Shown::On && pipe_kind(ep) != PipeKind::Wide {
            ep.channels = endpoint_mix_channels(&ep.id);
        }
    }
    let p = plan(&pipes, read_winglide_mic().as_ref());
    let find = |id: &str| pipes.iter().find(|e| e.id.eq_ignore_ascii_case(id));
    let name_of = |id: &str| match find(id) {
        Some(e) if !e.desc.is_empty() => e.desc.clone(),
        _ => "an unnamed VB-Cable endpoint".to_string(),
    };

    for id in &p.hide {
        let why = match find(id) {
            Some(e) if pipe_kind(e) == PipeKind::Wide => "VB-Cable's 16-channel endpoint".to_string(),
            Some(e) => format!(
                "a pipe of another VB-Cable driver device ({}), not WinGlide Mic's",
                e.pnp.as_deref().unwrap_or("?")
            ),
            None => "VB-Cable endpoint".to_string(),
        };
        let ok = try_set_endpoint_visibility(id, false);
        log_pipe_change(id, "off", ok, &format!("turned off '{}' ({id}): {why}", name_of(id)));
    }
    let mut turned_on = Vec::new();
    if let Some(id) = &p.show {
        let ok = try_set_endpoint_visibility(id, true);
        log_pipe_change(
            id,
            "on",
            ok,
            &format!(
                "turned '{}' ({id}) back on: WinGlide Mic hears the other laptop through it",
                name_of(id)
            ),
        );
        if ok {
            turned_on.push(name_of(id));
        }
    }
    if let Some(id) = &p.rename {
        let _ = try_rename_endpoint_via_policy_config(
            id,
            "WinGlide Audio Bridge",
            Some("Internal — Keep Real Speakers Selected"),
        );
    }
    turned_on
}

/// One line in winglide.log for each endpoint WinGlide turns off or on. The same change for the
/// same endpoint is written again only after a minute: one that fails, or that something else
/// keeps undoing, would otherwise repeat on every audio scan.
#[cfg(windows)]
fn log_pipe_change(id: &str, action: &str, ok: bool, what: &str) {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    static LAST: OnceLock<Mutex<HashMap<String, (String, Instant)>>> = OnceLock::new();
    let key = format!("{action}:{ok}");
    {
        let mut last = LAST
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((k, at)) = last.get(id)
            && *k == key
            && at.elapsed() < Duration::from_secs(60)
        {
            return;
        }
        last.insert(id.to_string(), (key, Instant::now()));
    }
    crate::secure_input::app_log(format!(
        "Audio pipes: {what}{}",
        if ok { "" } else { " (Windows refused)" }
    ));
}

/// Returns the names of VB-Cable pipes it turned back on (`tidy_vb_cable_pipes`).
#[cfg(windows)]
fn restore_physical_speaker_if_vcable_hijacked(render_roles: &[String; 3]) -> Vec<String> {
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    };

    // First, so the endpoints read below are the ones Windows has after it.
    let turned_on = tidy_vb_cable_pipes();
    if render_roles.iter().all(|s| s.is_empty()) {
        return turned_on;
    }
    let render_eps =
        read_active_mmdevice_branch_from_registry(MMDEVICES_RENDER, "{0.0.0.00000000}", &render_roles[0]);

    // Hijacked means Windows plays into VB-Cable's pipe. A user who picked another virtual device
    // (Sonar, VoiceMeeter) as their speaker chose it, and is left on it.
    let any_role_hijacked = render_roles.iter().any(|rid| {
        !rid.is_empty()
            && render_eps
                .iter()
                .any(|ep| ep.id.eq_ignore_ascii_case(rid) && ep.is_vb_cable)
    });
    if !any_role_hijacked {
        return turned_on;
    }
    // A renamed pipe (`Speakers (Internal - Keep Real Speakers Selected)`) has no cable keyword in
    // its name, so it is ruled out by `is_vb_cable` as well.
    let not_a_speaker = |ep: &CaptureEndpointInfo| ep.is_virtual_cable || ep.is_vb_cable;

    // Build candidate physical speaker list:
    // 1. Any non-virtual-cable speaker ALREADY assigned to one of the roles (e.g. `eCommunications` = Realtek Speakers!)
    // 2. Active built-in / USB / wired speakers (excluding disconnected Bluetooth stubs that reject SetDefaultEndpoint)
    // 3. Any remaining non-virtual-cable output endpoint
    let mut candidates: Vec<String> = Vec::new();
    for rid in render_roles {
        if let Some(ep) = render_eps
            .iter()
            .find(|ep| ep.id.eq_ignore_ascii_case(rid) && !not_a_speaker(ep))
            && !candidates.iter().any(|c| c.eq_ignore_ascii_case(&ep.id))
        {
            candidates.push(ep.id.clone());
        }
    }
    for ep in &render_eps {
        let lower = ep.name.to_ascii_lowercase();
        if !not_a_speaker(ep)
            && !lower.contains("bluetooth")
            && !candidates.iter().any(|c| c.eq_ignore_ascii_case(&ep.id))
        {
            candidates.push(ep.id.clone());
        }
    }
    for ep in &render_eps {
        if !not_a_speaker(ep) && !candidates.iter().any(|c| c.eq_ignore_ascii_case(&ep.id)) {
            candidates.push(ep.id.clone());
        }
    }

    for cand_id in candidates {
        let _ = set_windows_default_microphone(&cand_id);
        // Verify Windows Audiosrv actually accepted `cand_id` and moved `eMultimedia` off VB-Cable!
        let still_vcable = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)
                .ok()
                .and_then(|en| en.GetDefaultAudioEndpoint(eRender, eMultimedia).ok())
                .and_then(|d| d.GetId().ok())
                .map(|pw| {
                    let cur = pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pw.0 as *const _));
                    render_eps
                        .iter()
                        .any(|ep| ep.id.eq_ignore_ascii_case(&cur) && ep.is_vb_cable)
                })
                .unwrap_or(false)
        };
        if !still_vcable {
            break;
        }
    }
    turned_on
}

#[cfg(windows)]
fn extract_endpoint_guid(endpoint_id: &str) -> Option<&str> {
    let guid = endpoint_id.rsplit('.').next()?;
    (guid.starts_with('{') && guid.ends_with('}')).then_some(guid)
}

#[cfg(windows)]
fn endpoint_pnp_id_from_registry(branch: &str, endpoint_id: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    let guid = extract_endpoint_guid(endpoint_id)?;
    let path: Vec<u16> = format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\{branch}\{guid}\Properties"
    )
    .encode_utf16()
    .chain(std::iter::once(0))
    .collect();
    let val_name: Vec<u16> = "{b3f8fa53-0004-438e-9003-51a46e139bfc},2"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let mut ty: u32 = 0;
        let mut cb: u32 = 0;
        let ok = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut cb,
        ) == 0
            && ty == REG_SZ
            && (2..=1024).contains(&cb);
        let out = if ok {
            let mut buf = vec![0u16; (cb as usize) / 2 + 1];
            if RegQueryValueExW(
                hkey,
                val_name.as_ptr(),
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut cb,
            ) == 0
            {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
                (!s.is_empty()).then_some(s)
            } else {
                None
            }
        } else {
            None
        };
        RegCloseKey(hkey);
        out
    }
}

/// True for VB-Cable's own playback pipe, which the speaker mute guard must never mute. A user's
/// virtual speaker (Sonar, NVIDIA) is muted like any other while the sound plays on a peer.
#[cfg(windows)]
fn endpoint_is_vb_cable_by_id(endpoint_id: &str) -> bool {
    let eps = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
        "{0.0.0.00000000}",
        "",
    );
    eps.iter()
        .any(|ep| ep.id.eq_ignore_ascii_case(endpoint_id) && ep.is_vb_cable)
}

#[cfg(windows)]
fn endpoint_mix_channels(endpoint_id: &str) -> Option<u16> {
    use windows::Win32::Media::Audio::{IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{
        CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree,
    };
    use windows_core::PCWSTR;

    let wide: Vec<u16> = endpoint_id
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let en = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_INPROC_SERVER,
        )
        .ok()?;
        let dev = en.GetDevice(PCWSTR(wide.as_ptr())).ok()?;
        let ac = dev.Activate::<IAudioClient>(CLSCTX_ALL, None).ok()?;
        let fmt_ptr = ac.GetMixFormat().ok()?;
        if fmt_ptr.is_null() {
            return None;
        }
        let ch = (*fmt_ptr).nChannels;
        CoTaskMemFree(Some(fmt_ptr as *const _));
        Some(ch)
    }
}

/// Ensures active VB-Audio / WinGlide virtual cable endpoints (both Render pipe and Capture mic)
/// are unmuted and at 100% endpoint volume so audio routed through `WinGlide Internal Audio Pipe`
/// always emerges at full volume on `WinGlide Mic`. Never touches physical speakers or mics.
#[cfg(windows)]
fn ensure_vcable_endpoints_unmuted_full_volume() {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{
        CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows_core::{GUID, PCWSTR};

    let render_eps = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
        "{0.0.0.00000000}",
        "",
    );
    let capture_eps = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture",
        "{0.0.1.00000000}",
        "",
    );
    let mut target_ids: Vec<String> = Vec::new();
    // VB-Cable's endpoints only: "vb-audio" in the name also matched VB-Audio's other products
    // (Hi-Fi Cable), which this must never set to full volume.
    for ep in render_eps.iter().chain(capture_eps.iter()) {
        if ep.is_vb_cable || ep.is_winglide_cable {
            target_ids.push(ep.id.clone());
        }
    }
    if target_ids.is_empty() {
        return;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_INPROC_SERVER,
        ) else {
            return;
        };
        for id in target_ids {
            let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
            if let Ok(dev) = en.GetDevice(PCWSTR(wide.as_ptr()))
                && let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            {
                if vol.GetMute().ok().is_some_and(|m| m.as_bool()) {
                    let _ = vol.SetMute(false, &GUID::zeroed());
                }
                if vol
                    .GetMasterVolumeLevelScalar()
                    .ok()
                    .is_some_and(|lvl| lvl < 0.99)
                {
                    let _ = vol.SetMasterVolumeLevelScalar(1.0, &GUID::zeroed());
                }
            }
        }
    }
}

#[cfg(not(windows))]
fn ensure_vcable_endpoints_unmuted_full_volume() {}

/// Collects compact diagnostic lines for every active VB-Audio / WinGlide endpoint and the current
/// default physical speaker & microphone (zero forbidden `cpal` calls).
#[cfg(windows)]
pub fn collect_audio_endpoint_diagnostics() -> Vec<String> {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eConsole, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree,
    };
    use windows_core::PCWSTR;

    let mut lines = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_INPROC_SERVER,
        ) else {
            return lines;
        };
        let def_ren = en
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()
            .and_then(|d| {
                let pw = d.GetId().ok()?;
                let s = pw.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pw.0 as *const _));
                Some(s)
            })
            .unwrap_or_default();
        let def_cap = en
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .ok()
            .and_then(|d| {
                let pw = d.GetId().ok()?;
                let s = pw.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pw.0 as *const _));
                Some(s)
            })
            .unwrap_or_default();

        let render_eps = read_active_mmdevice_branch_from_registry(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
            "{0.0.0.00000000}",
            &def_ren,
        );
        let capture_eps = read_active_mmdevice_branch_from_registry(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture",
            "{0.0.1.00000000}",
            &def_cap,
        );

        let inspect = |flow: &str, branch: &str, ep: &CaptureEndpointInfo, out: &mut Vec<String>| {
            if !ep.is_default && !ep.is_virtual_cable && !ep.is_vb_cable && !ep.is_winglide_cable {
                return;
            }
            let wide: Vec<u16> = ep.id.encode_utf16().chain(std::iter::once(0)).collect();
            let mut ch = 0u16;
            let mut rate = 0u32;
            let mut vol_pct = -1i32;
            let mut muted = false;
            if let Ok(dev) = en.GetDevice(PCWSTR(wide.as_ptr())) {
                if let Ok(ac) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None)
                    && let Ok(fmt_ptr) = ac.GetMixFormat()
                    && !fmt_ptr.is_null()
                {
                    ch = (*fmt_ptr).nChannels;
                    rate = (*fmt_ptr).nSamplesPerSec;
                    CoTaskMemFree(Some(fmt_ptr as *const _));
                }
                if let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                    if let Ok(v) = vol.GetMasterVolumeLevelScalar() {
                        vol_pct = (v * 100.0).round() as i32;
                    }
                    if let Ok(m) = vol.GetMute() {
                        muted = m.as_bool();
                    }
                }
            }
            let pnp = endpoint_pnp_id_from_registry(branch, &ep.id).unwrap_or_default();
            let mut tags = Vec::new();
            if ep.is_default {
                tags.push("default");
            }
            if ep.is_winglide_cable || ep.is_vb_cable {
                tags.push("vcable");
            } else if ep.is_virtual_cable {
                // Another vendor's virtual device (VoiceMeeter, Steam), not WinGlide's.
                tags.push("virtual");
            }
            let tag_str = tags.join(",");
            out.push(format!(
                "{flow} [{tag_str}] '{}' ch={ch} rate={rate}Hz vol={vol_pct}% muted={muted}{}",
                ep.name,
                if pnp.is_empty() {
                    String::new()
                } else {
                    format!(" pnp={pnp}")
                }
            ));
        };

        for ep in &render_eps {
            inspect("RENDER", "Render", ep, &mut lines);
        }
        for ep in &capture_eps {
            inspect("CAPTURE", "Capture", ep, &mut lines);
        }
    }
    lines
}

#[cfg(not(windows))]
pub fn collect_audio_endpoint_diagnostics() -> Vec<String> {
    Vec::new()
}

/// Explicitly unmutes Windows' current default physical playback speaker (never touches virtual
/// cables) and returns its friendly name.
#[cfg(windows)]
pub fn unmute_default_physical_speaker() -> Result<String, String> {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree,
    };
    use windows_core::GUID;

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let en = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_INPROC_SERVER,
        )
        .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
        let dev = en
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|e| format!("No default playback speaker: {e}"))?;
        let pw = dev
            .GetId()
            .map_err(|e| format!("GetId: {e}"))?;
        let id = pw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(pw.0 as *const _));
        let render_eps = read_active_mmdevice_branch_from_registry(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
            "{0.0.0.00000000}",
            &id,
        );
        let name = render_eps
            .iter()
            .find(|e| e.id.eq_ignore_ascii_case(&id))
            .map(|e| e.name.clone())
            .unwrap_or_else(|| "Default Speaker".into());
        let vol = dev
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .map_err(|e| format!("IAudioEndpointVolume: {e}"))?;
        vol.SetMute(false, &GUID::zeroed())
            .map_err(|e| format!("SetMute(false): {e}"))?;
        Ok(name)
    }
}

#[cfg(not(windows))]
pub fn unmute_default_physical_speaker() -> Result<String, String> {
    Err("Supported on Windows only".into())
}

/// One app's sound session in the Windows volume mixer, on one playback device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppAudioSession {
    pub pid: u32,
    /// The program's file name without `.exe` (`chrome`, `msedgewebview2`), or `System sounds`.
    pub app: String,
    pub muted: bool,
    /// Playing right now, not just open.
    pub playing: bool,
}

#[cfg(windows)]
fn process_short_name(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(h);
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let file = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
        let lower = file.to_ascii_lowercase();
        Some(match lower.strip_suffix(".exe") {
            Some(_) => file[..file.len() - 4].to_string(),
            None => file,
        })
    }
}

/// Calls `f` for every app sound session on every active playback device, VB-Cable's pipes
/// excepted (nobody listens to those). This is what the Windows volume mixer shows, and where an
/// app muted on its own (16 Dec 2026: Chrome, Edge WebView2 and System sounds, left muted by
/// another app's "mute while dictating") stays silent although the speaker itself is fine.
#[cfg(windows)]
fn for_each_app_session(
    mut f: impl FnMut(&windows::Win32::Media::Audio::ISimpleAudioVolume, &AppAudioSession),
) {
    use windows::Win32::Media::Audio::{
        AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionControl2,
        IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
        eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree,
    };
    use windows_core::Interface;

    let pipes: Vec<String> = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
        "{0.0.0.00000000}",
        "",
    )
    .into_iter()
    .filter(|e| e.is_vb_cable)
    .map(|e| e.id)
    .collect();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_INPROC_SERVER,
        ) else {
            return;
        };
        let Ok(devices) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return;
        };
        for i in 0..devices.GetCount().unwrap_or(0) {
            let Ok(dev) = devices.Item(i) else { continue };
            let id = dev
                .GetId()
                .ok()
                .map(|pw| {
                    let s = pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pw.0 as *const _));
                    s
                })
                .unwrap_or_default();
            if pipes.iter().any(|p| p.eq_ignore_ascii_case(&id)) {
                continue;
            }
            let Ok(manager) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
            for s in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(control) = sessions.GetSession(s) else { continue };
                let Ok(control2) = control.cast::<IAudioSessionControl2>() else { continue };
                let Ok(volume) = control.cast::<ISimpleAudioVolume>() else { continue };
                // S_OK means system sounds, S_FALSE any other session.
                let system = control2.IsSystemSoundsSession().0 == 0;
                let pid = control2.GetProcessId().unwrap_or(0);
                let app = if system {
                    "System sounds".to_string()
                } else {
                    process_short_name(pid).unwrap_or_else(|| format!("process {pid}"))
                };
                let session = AppAudioSession {
                    pid,
                    app,
                    muted: volume.GetMute().is_ok_and(|m| m.as_bool()),
                    playing: control
                        .GetState()
                        .is_ok_and(|st| st == AudioSessionStateActive),
                };
                f(&volume, &session);
            }
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn push_unique(list: &mut Vec<String>, name: &str) {
    if !list.iter().any(|n| n.eq_ignore_ascii_case(name)) {
        list.push(name.to_string());
    }
}

/// Unmutes every app muted in the Windows volume mixer, then reads it again. Returns the apps
/// it unmuted and the ones still muted.
#[cfg(windows)]
fn unmute_app_sessions() -> (Vec<String>, Vec<String>) {
    let mut tried: Vec<String> = Vec::new();
    for_each_app_session(|volume, s| {
        if s.muted
            && unsafe { volume.SetMute(false, &windows_core::GUID::zeroed()) }.is_ok()
        {
            push_unique(&mut tried, &s.app);
        }
    });
    let mut still: Vec<String> = Vec::new();
    for_each_app_session(|_, s| {
        if s.muted {
            push_unique(&mut still, &s.app);
        }
    });
    let unmuted = tried
        .into_iter()
        .filter(|a| !still.iter().any(|s| s.eq_ignore_ascii_case(a)))
        .collect();
    (unmuted, still)
}

/// Apps other than WinGlide playing sound right now (system sounds aside). Windows audio is
/// restarted only when this is empty: a restart cuts every app's sound and drops the temporary
/// mutes other apps hold, which they then never restore.
#[cfg(windows)]
pub fn apps_playing_now() -> Vec<String> {
    let own_pid = std::process::id();
    let mut playing: Vec<String> = Vec::new();
    for_each_app_session(|_, s| {
        if s.playing
            && s.pid != own_pid
            && s.app != "System sounds"
            && !s.app.eq_ignore_ascii_case("winglide")
        {
            push_unique(&mut playing, &s.app);
        }
    });
    playing
}

#[cfg(not(windows))]
pub fn apps_playing_now() -> Vec<String> {
    Vec::new()
}

#[cfg(windows)]
fn current_render_roles() -> [String; 3] {
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eCommunications, eConsole, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    };
    let mut roles = [String::new(), String::new(), String::new()];
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            for (i, role) in [eConsole, eMultimedia, eCommunications].into_iter().enumerate() {
                if let Ok(dev) = en.GetDefaultAudioEndpoint(eRender, role)
                    && let Ok(pw) = dev.GetId()
                {
                    roles[i] = pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pw.0 as *const _));
                }
            }
        }
    }
    roles
}

#[cfg(windows)]
fn render_endpoint_muted(endpoint_id: &str) -> Option<bool> {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{
        CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows_core::PCWSTR;
    if endpoint_id.is_empty() {
        return None;
    }
    let wide: Vec<u16> = endpoint_id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)
            .and_then(|en| en.GetDevice(PCWSTR(wide.as_ptr())))
            .and_then(|dev| dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None))
            .and_then(|vol| vol.GetMute())
            .ok()
            .map(|m| m.as_bool())
    }
}

/// Audio Repair, non-elevated. Puts VB-Cable's pipes right (unmuted, 100%, no 16ch or duplicate
/// pipe shown), moves Windows off the pipe if it plays into it, and unmutes apps muted in the
/// volume mixer. Then it reads Windows again and says what is still wrong: until 16 Dec 2026 it
/// said "Repaired" whatever it found, while Chrome and System sounds stayed muted.
#[cfg(windows)]
pub fn repair_vcable_audio_now() -> String {
    use crate::audio_check::{RepairFindings, repair_summary};

    // The pipe first, so a pipe turned back on is unmuted and at full volume too.
    let pipes_turned_on = restore_physical_speaker_if_vcable_hijacked(&current_render_roles());
    ensure_vcable_endpoints_unmuted_full_volume();
    let (apps_unmuted, apps_still_muted) = unmute_app_sessions();

    let roles = current_render_roles();
    let render_eps = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
        "{0.0.0.00000000}",
        &roles[0],
    );
    let capture_eps = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture",
        "{0.0.1.00000000}",
        "",
    );
    let default_ep = render_eps.iter().find(|e| e.is_default);
    let output = default_ep
        .map(|e| e.name.clone())
        .or_else(|| (!roles[0].is_empty()).then(|| "an unnamed playback device".to_string()));
    let output_muted = render_endpoint_muted(&roles[0]).unwrap_or(false);
    let output_muted_for_streaming = output_muted
        && read_speaker_marker().is_some_and(|m| m.eq_ignore_ascii_case(&roles[0]));
    repair_summary(&RepairFindings {
        output,
        output_muted,
        output_muted_for_streaming,
        output_is_vb_cable: default_ep.is_some_and(|e| e.is_vb_cable),
        apps_unmuted,
        apps_still_muted,
        vb_pipes: render_eps.iter().filter(|e| e.is_vb_cable).count(),
        vb_mics: capture_eps
            .iter()
            .filter(|e| e.is_vb_cable || e.is_winglide_cable)
            .count(),
        pipes_turned_on,
    })
}

#[cfg(not(windows))]
pub fn repair_vcable_audio_now() -> String {
    "Supported on Windows only".into()
}

/// Runs a 450 ms silent-to-room WASAPI loopback self-test directly from the live stereo
/// `WinGlide Internal Audio Pipe` (Render) into `WinGlide Mic` (Capture) using a 440 Hz tone
/// (never touches physical speakers) and returns an exact PASS/FAIL diagnostic verdict.
#[cfg(windows)]
pub fn run_vcable_loopback_selftest() -> String {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, IAudioCaptureClient, IAudioClient,
        IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree,
    };
    use windows_core::PCWSTR;

    ensure_vcable_endpoints_unmuted_full_volume();
    let render_eps = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
        "{0.0.0.00000000}",
        "",
    );
    let capture_eps = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture",
        "{0.0.1.00000000}",
        "",
    );
    let Some(cap_ep) = capture_eps.iter().find(|e| e.is_winglide_cable) else {
        return "FAIL: No active WinGlide Mic (VB-Audio Capture) endpoint found".into();
    };
    let cap_pnp = endpoint_pnp_id_from_registry("Capture", &cap_ep.id);

    // VB-Cable's pipes only: with `is_virtual_cable`, the fallback below could pick SteelSeries
    // Sonar or NVIDIA's virtual device as "the pipe", whose tone can never reach the WinGlide mic.
    let vc_renders: Vec<&CaptureEndpointInfo> =
        render_eps.iter().filter(|e| e.is_vb_cable).collect();
    if vc_renders.is_empty() {
        return format!(
            "FAIL: No active VB-Audio Render pipe found for '{}'",
            cap_ep.name
        );
    }

    // Prefer stereo (`<= 2ch`) Render endpoint on the exact same PnP instance as `WinGlide Mic`.
    let ren_ep = vc_renders
        .iter()
        .copied()
        .find(|e| {
            let ch_ok = endpoint_mix_channels(&e.id).is_some_and(|c| c > 0 && c <= 2);
            let pnp_ok = cap_pnp.as_deref().is_some_and(|cp| {
                endpoint_pnp_id_from_registry("Render", &e.id)
                    .is_some_and(|rp| rp.eq_ignore_ascii_case(cp))
            });
            ch_ok && pnp_ok && !e.name.to_ascii_lowercase().contains("16ch")
        })
        .or_else(|| {
            vc_renders
                .iter()
                .copied()
                .find(|e| endpoint_mix_channels(&e.id).is_some_and(|c| c > 0 && c <= 2))
        })
        .unwrap_or(vc_renders[0]);

    let result: Result<String, String> = (|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let en = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_INPROC_SERVER,
        )
        .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;

        let ren_w: Vec<u16> = ren_ep.id.encode_utf16().chain(std::iter::once(0)).collect();
        let cap_w: Vec<u16> = cap_ep.id.encode_utf16().chain(std::iter::once(0)).collect();
        let ren_dev = en
            .GetDevice(PCWSTR(ren_w.as_ptr()))
            .map_err(|e| format!("GetDevice(render): {e}"))?;
        let cap_dev = en
            .GetDevice(PCWSTR(cap_w.as_ptr()))
            .map_err(|e| format!("GetDevice(capture): {e}"))?;

        let (ren_vol, ren_muted) = ren_dev
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .ok()
            .map(|v| {
                (
                    (v.GetMasterVolumeLevelScalar().unwrap_or(0.0) * 100.0).round() as i32,
                    v.GetMute().map(|m| m.as_bool()).unwrap_or(false),
                )
            })
            .unwrap_or((-1, false));
        let (cap_vol, cap_muted) = cap_dev
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .ok()
            .map(|v| {
                (
                    (v.GetMasterVolumeLevelScalar().unwrap_or(0.0) * 100.0).round() as i32,
                    v.GetMute().map(|m| m.as_bool()).unwrap_or(false),
                )
            })
            .unwrap_or((-1, false));

        let rac = ren_dev
            .Activate::<IAudioClient>(CLSCTX_ALL, None)
            .map_err(|e| format!("Activate render IAudioClient: {e}"))?;
        let cac = cap_dev
            .Activate::<IAudioClient>(CLSCTX_ALL, None)
            .map_err(|e| format!("Activate capture IAudioClient: {e}"))?;

        let r_fmt = rac
            .GetMixFormat()
            .map_err(|e| format!("Render GetMixFormat: {e}"))?;
        let c_fmt = cac
            .GetMixFormat()
            .map_err(|e| {
                CoTaskMemFree(Some(r_fmt as *const _));
                format!("Capture GetMixFormat: {e}")
            })?;

        let r_ch = (*r_fmt).nChannels.max(1) as usize;
        let r_rate = (*r_fmt).nSamplesPerSec.max(8_000);
        let r_bits = (*r_fmt).wBitsPerSample;
        let c_ch = (*c_fmt).nChannels.max(1) as usize;
        let c_rate = (*c_fmt).nSamplesPerSec.max(8_000);
        let c_bits = (*c_fmt).wBitsPerSample;

        let init_r = rac.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, r_fmt, None);
        let init_c = cac.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, c_fmt, None);
        CoTaskMemFree(Some(r_fmt as *const _));
        CoTaskMemFree(Some(c_fmt as *const _));

        init_r.map_err(|e| format!("Render Initialize ({r_ch}ch@{r_rate}Hz): {e}"))?;
        init_c.map_err(|e| format!("Capture Initialize ({c_ch}ch@{c_rate}Hz): {e}"))?;

        let r_buf_sz = rac
            .GetBufferSize()
            .map_err(|e| format!("GetBufferSize: {e}"))?;
        let r_client = rac
            .GetService::<IAudioRenderClient>()
            .map_err(|e| format!("GetService IAudioRenderClient: {e}"))?;
        let c_client = cac
            .GetService::<IAudioCaptureClient>()
            .map_err(|e| format!("GetService IAudioCaptureClient: {e}"))?;

        cac.Start().map_err(|e| format!("Capture Start: {e}"))?;
        rac.Start().map_err(|e| format!("Render Start: {e}"))?;

        let mut phase = 0.0f64;
        let mut max_peak = 0.0f32;
        let mut captured_frames = 0u64;

        for _ in 0..28 {
            if let Ok(pad) = rac.GetCurrentPadding() {
                let avail = r_buf_sz.saturating_sub(pad);
                if avail > 0
                    && let Ok(ptr) = r_client.GetBuffer(avail)
                {
                    if r_bits == 32 {
                        let slice = std::slice::from_raw_parts_mut(
                            ptr as *mut f32,
                            (avail as usize) * r_ch,
                        );
                        for frame in slice.chunks_mut(r_ch) {
                            let s = (0.4 * phase.sin()) as f32;
                            phase += std::f64::consts::TAU * 440.0 / (r_rate as f64);
                            frame.fill(s);
                        }
                    } else if r_bits == 16 {
                        let slice = std::slice::from_raw_parts_mut(
                            ptr as *mut i16,
                            (avail as usize) * r_ch,
                        );
                        for frame in slice.chunks_mut(r_ch) {
                            let s = (0.4 * phase.sin() * 32767.0) as i16;
                            phase += std::f64::consts::TAU * 440.0 / (r_rate as f64);
                            frame.fill(s);
                        }
                    }
                    let _ = r_client.ReleaseBuffer(avail, 0);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
            while let Ok(pkt) = c_client.GetNextPacketSize() {
                if pkt == 0 {
                    break;
                }
                let mut p_data = std::ptr::null_mut();
                let mut n_frames = 0u32;
                let mut flags = 0u32;
                if c_client
                    .GetBuffer(&mut p_data, &mut n_frames, &mut flags, None, None)
                    .is_ok()
                {
                    let silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;
                    if !silent && !p_data.is_null() && n_frames > 0 {
                        if c_bits == 32 {
                            let samples = std::slice::from_raw_parts(
                                p_data as *const f32,
                                (n_frames as usize) * c_ch,
                            );
                            for &v in samples {
                                max_peak = max_peak.max(v.abs());
                            }
                        } else if c_bits == 16 {
                            let samples = std::slice::from_raw_parts(
                                p_data as *const i16,
                                (n_frames as usize) * c_ch,
                            );
                            for &v in samples {
                                max_peak = max_peak.max((v as f32 / 32768.0).abs());
                            }
                        }
                    }
                    captured_frames += n_frames as u64;
                    let _ = c_client.ReleaseBuffer(n_frames);
                } else {
                    break;
                }
            }
        }

        let _ = rac.Stop();
        let _ = cac.Stop();
        let peak_pct = (max_peak * 100.0).round() as u32;
        if max_peak >= 0.05 {
            Ok(format!(
                "PASS: VB-Cable loopback OK (peak={peak_pct}%, {captured_frames} frames, '{}' {r_ch}ch@{r_rate}Hz vol={ren_vol}% muted={ren_muted} -> '{}' {c_ch}ch@{c_rate}Hz vol={cap_vol}% muted={cap_muted}; active_pipes={})",
                ren_ep.name,
                cap_ep.name,
                vc_renders.len()
            ))
        } else {
            Ok(format!(
                "FAIL: VB-Cable silent (peak={peak_pct}%, {captured_frames} frames, '{}' {r_ch}ch@{r_rate}Hz vol={ren_vol}% muted={ren_muted} -> '{}' {c_ch}ch@{c_rate}Hz vol={cap_vol}% muted={cap_muted}; active_pipes={})",
                ren_ep.name,
                cap_ep.name,
                vc_renders.len()
            ))
        }
    })();

    match result {
        Ok(s) => s,
        Err(e) => format!("FAIL: {e}"),
    }
}

#[cfg(not(windows))]
pub fn run_vcable_loopback_selftest() -> String {
    "FAIL: Supported on Windows only".into()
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
const MMDEVICES_RENDER: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render";
#[cfg(windows)]
const MMDEVICES_CAPTURE: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture";
/// `PKEY_Device_DeviceDesc`: the endpoint's own name (`CABLE Input`).
#[cfg(windows)]
const PKEY_ENDPOINT_NAME: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},2";
/// The device's name: Windows 11's friendly subtitle (`,26`, e.g. `Razer Seiren V3 Mini`), else
/// the controller's (`,6`, e.g. `VB-Audio Virtual Cable`).
#[cfg(windows)]
const PKEY_DEVICE_NAMES: [&str; 2] = [
    "{b3f8fa53-0004-438e-9003-51a46e139bfc},26",
    "{b3f8fa53-0004-438e-9003-51a46e139bfc},6",
];
/// The driver device the endpoint belongs to (`{1}.ROOT\MEDIA\0002`).
#[cfg(windows)]
const PKEY_DRIVER_DEVICE: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},2";
/// `PKEY_AudioEndpoint_FormFactor`.
#[cfg(windows)]
const PKEY_FORM_FACTOR: &str = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},0";

#[cfg(windows)]
fn reg_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// An endpoint's `Properties` key under `MMDevices`, open for reading.
#[cfg(windows)]
struct MmProps(windows_sys::Win32::System::Registry::HKEY);

#[cfg(windows)]
impl MmProps {
    /// A text property, trimmed; `None` when it is missing or empty.
    fn sz(&self, val_name: &str) -> Option<String> {
        use windows_sys::Win32::System::Registry::{REG_SZ, RegQueryValueExW};
        let vn = reg_wide_nul(val_name);
        unsafe {
            let mut ty: u32 = 0;
            let mut cb: u32 = 0;
            if RegQueryValueExW(
                self.0,
                vn.as_ptr(),
                std::ptr::null(),
                &mut ty,
                std::ptr::null_mut(),
                &mut cb,
            ) != 0
                || ty != REG_SZ
                || !(2..=1024).contains(&cb)
            {
                return None;
            }
            let mut buf = vec![0u16; (cb as usize) / 2 + 1];
            if RegQueryValueExW(
                self.0,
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

    /// A number property.
    fn dword(&self, val_name: &str) -> Option<u32> {
        use windows_sys::Win32::System::Registry::{REG_DWORD, RegQueryValueExW};
        let vn = reg_wide_nul(val_name);
        let mut value: u32 = 0;
        let mut ty: u32 = 0;
        let mut cb = std::mem::size_of::<u32>() as u32;
        let rc = unsafe {
            RegQueryValueExW(
                self.0,
                vn.as_ptr(),
                std::ptr::null(),
                &mut ty,
                &mut value as *mut u32 as *mut u8,
                &mut cb,
            )
        };
        (rc == 0 && ty == REG_DWORD).then_some(value)
    }

    fn device_name(&self) -> String {
        PKEY_DEVICE_NAMES
            .iter()
            .find_map(|k| self.sz(k))
            .unwrap_or_default()
    }
}

/// Calls `visit` with the key name (`{guid}`), `DeviceState` and `Properties` of every endpoint
/// under `HKLM\<reg_branch>` that has them, on or off.
#[cfg(windows)]
fn for_each_mmdevice_endpoint(reg_branch: &str, mut visit: impl FnMut(&str, u32, &MmProps)) {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
        RegQueryValueExW,
    };
    let base_path = reg_wide_nul(reg_branch);
    unsafe {
        let mut root_key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, base_path.as_ptr(), 0, KEY_READ, &mut root_key) != 0 {
            return;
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
            let sub_w = reg_wide_nul(&guid_str);
            if RegOpenKeyExW(root_key, sub_w.as_ptr(), 0, KEY_READ, &mut ep_key) != 0 {
                continue;
            }
            let mut state: u32 = 0;
            let mut st_ty: u32 = 0;
            let mut st_cb = std::mem::size_of::<u32>() as u32;
            let st_name = reg_wide_nul("DeviceState");
            let ok_state = RegQueryValueExW(
                ep_key,
                st_name.as_ptr(),
                std::ptr::null(),
                &mut st_ty,
                &mut state as *mut u32 as *mut u8,
                &mut st_cb,
            ) == 0
                && st_ty == REG_DWORD;
            if ok_state {
                let mut prop_key: HKEY = std::ptr::null_mut();
                let prop_w = reg_wide_nul("Properties");
                if RegOpenKeyExW(ep_key, prop_w.as_ptr(), 0, KEY_READ, &mut prop_key) == 0 {
                    visit(&guid_str, state, &MmProps(prop_key));
                    RegCloseKey(prop_key);
                }
            }
            RegCloseKey(ep_key);
        }
        RegCloseKey(root_key);
    }
}

#[cfg(windows)]
fn read_active_mmdevice_branch_from_registry(
    reg_branch: &str,
    prefix: &str,
    default_id: &str,
) -> Vec<CaptureEndpointInfo> {
    let mut out = Vec::new();
    for_each_mmdevice_endpoint(reg_branch, |guid_str, state, props| {
        if state != crate::vb_pipes::DEVICE_STATE_ACTIVE {
            return;
        }
        let desc = props
            .sz(PKEY_ENDPOINT_NAME)
            .unwrap_or_else(|| "Microphone".into());
        let iface = props.device_name();
        let full_name = if iface.is_empty() || desc.contains(&iface) {
            desc.clone()
        } else {
            format!("{desc} ({iface})")
        };
        let full_id = format!("{prefix}.{guid_str}");
        let is_default = !default_id.is_empty() && full_id.eq_ignore_ascii_case(default_id);
        out.push(CaptureEndpointInfo {
            id: full_id,
            is_virtual_cable: is_virtual_cable_name(&full_name),
            is_winglide_cable: crate::mic_default::is_winglide_cable_capture(&desc, &iface),
            is_vb_cable: crate::audio_check::is_vb_cable_endpoint(&desc, &iface),
            name: full_name,
            is_default,
        });
    });
    out
}

/// VB-Cable's playback endpoints, on and off, with what the driver says about each. The live
/// endpoint list leaves out the ones that are off, and those are the ones to turn back on.
#[cfg(windows)]
fn read_vb_cable_render_pipes() -> Vec<crate::vb_pipes::PipeEndpoint> {
    let mut out = Vec::new();
    for_each_mmdevice_endpoint(MMDEVICES_RENDER, |guid_str, state, props| {
        let Some(shown) = crate::vb_pipes::shown_from_device_state(state) else {
            return;
        };
        // No fallback name: an endpoint Windows has not named yet must read as unknown.
        let desc = props.sz(PKEY_ENDPOINT_NAME).unwrap_or_default();
        let iface = props.device_name();
        if !crate::audio_check::is_vb_cable_endpoint(&desc, &iface) {
            return;
        }
        out.push(crate::vb_pipes::PipeEndpoint {
            id: format!("{{0.0.0.00000000}}.{guid_str}"),
            desc,
            iface,
            pnp: props.sz(PKEY_DRIVER_DEVICE),
            shown,
            channels: None,
            form_factor: props.dword(PKEY_FORM_FACTOR),
        });
    });
    out
}

/// WinGlide's microphone (`vb_pipes::winglide_mic`), from VB-Cable's recording endpoints that are on.
#[cfg(windows)]
fn read_winglide_mic() -> Option<crate::vb_pipes::WinGlideMic> {
    let mics: Vec<crate::vb_pipes::MicEndpoint> =
        read_active_mmdevice_branch_from_registry(MMDEVICES_CAPTURE, "{0.0.1.00000000}", "")
            .into_iter()
            .filter(|c| c.is_winglide_cable)
            .map(|c| crate::vb_pipes::MicEndpoint {
                pnp: endpoint_pnp_id_from_registry("Capture", &c.id),
                name: c.name,
            })
            .collect();
    crate::vb_pipes::winglide_mic(&mics)
}

/// Rename `CABLE Output` -> `WinGlide Mic (<Peer>)` (`Shared Laptop Microphone`) live via
/// `IPolicyConfig::SetPropertyValue` (zero UAC prompt, instant `System > Sound` update!).
#[cfg(windows)]
pub fn try_rename_endpoint_via_policy_config(
    endpoint_id: &str,
    new_desc: &str,
    new_subtitle: Option<&str>,
) -> bool {
    use std::ffi::c_void;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::core::{GUID, HRESULT, IUnknown, Interface, PCWSTR};

    #[repr(C)]
    struct PropertyKey {
        fmtid: GUID,
        pid: u32,
    }

    #[repr(C)]
    struct PropVariantLpwstr {
        vt: u16,
        reserved1: u16,
        reserved2: u16,
        reserved3: u16,
        pwsz_val: *const u16,
        pad: usize,
    }

    #[repr(C)]
    struct IPolicyConfigVtblProp {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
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
        set_property_value: unsafe extern "system" fn(
            *mut c_void,
            PCWSTR,
            i32,
            *const PropertyKey,
            *const PropVariantLpwstr,
        ) -> HRESULT,
        set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT,
        set_endpoint_visibility: unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT,
    }

    const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IID_POLICY_CONFIG_WIN10: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
    const IID_POLICY_CONFIG_VISTA: GUID = GUID::from_u128(0x568b9108_44bf_40b4_9006_86afe5b5a620);
    const PKEY_DEVICE_DESC: PropertyKey = PropertyKey {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 2,
    };
    const PKEY_DEVICE_ADAPTER: PropertyKey = PropertyKey {
        fmtid: GUID::from_u128(0xb3f8fa53_0004_438e_9003_51a46e139bfc),
        pid: 6,
    };

    let wide_id: Vec<u16> = endpoint_id.encode_utf16().chain(std::iter::once(0)).collect();
    let wide_desc: Vec<u16> = new_desc.encode_utf16().chain(std::iter::once(0)).collect();
    let pv_desc = PropVariantLpwstr {
        vt: 31, // VT_LPWSTR
        reserved1: 0,
        reserved2: 0,
        reserved3: 0,
        pwsz_val: wide_desc.as_ptr(),
        pad: 0,
    };

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(unk) = CoCreateInstance::<_, IUnknown>(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)
        else {
            return false;
        };
        let mut raw_ifc: *mut c_void = std::ptr::null_mut();
        let query = (**((unk.as_raw()) as *const *const IPolicyConfigVtblProp)).query_interface;
        let mut hr = query(unk.as_raw(), &IID_POLICY_CONFIG_WIN10, &mut raw_ifc);
        if hr.is_err() || raw_ifc.is_null() {
            hr = query(unk.as_raw(), &IID_POLICY_CONFIG_VISTA, &mut raw_ifc);
        }
        if hr.is_err() || raw_ifc.is_null() {
            return false;
        }
        let vtbl = &**(raw_ifc as *const *const IPolicyConfigVtblProp);
        let set_hr = (vtbl.set_property_value)(
            raw_ifc,
            PCWSTR(wide_id.as_ptr()),
            0,
            &PKEY_DEVICE_DESC,
            &pv_desc,
        );
        if let Some(sub) = new_subtitle {
            let wide_sub: Vec<u16> = sub.encode_utf16().chain(std::iter::once(0)).collect();
            let pv_sub = PropVariantLpwstr {
                vt: 31,
                reserved1: 0,
                reserved2: 0,
                reserved3: 0,
                pwsz_val: wide_sub.as_ptr(),
                pad: 0,
            };
            let _ = (vtbl.set_property_value)(
                raw_ifc,
                PCWSTR(wide_id.as_ptr()),
                0,
                &PKEY_DEVICE_ADAPTER,
                &pv_sub,
            );
        }
        let _ = vtbl.set_endpoint_visibility;
        (vtbl.release)(raw_ifc);
        set_hr.is_ok()
    }
}

#[cfg(not(windows))]
pub fn try_rename_endpoint_via_policy_config(
    _endpoint_id: &str,
    _new_desc: &str,
    _new_subtitle: Option<&str>,
) -> bool {
    false
}

#[cfg(windows)]
pub fn try_set_endpoint_visibility(endpoint_id: &str, visible: bool) -> bool {
    use std::ffi::c_void;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::core::{GUID, HRESULT, IUnknown, Interface, PCWSTR};

    #[repr(C)]
    struct IPolicyConfigVtblVis {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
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
        set_default_endpoint: usize,
        set_endpoint_visibility: unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT,
    }

    const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IID_POLICY_CONFIG_WIN10: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

    let wide_id: Vec<u16> = endpoint_id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(unk) = CoCreateInstance::<_, IUnknown>(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)
        else {
            return false;
        };
        let mut raw_ifc: *mut c_void = std::ptr::null_mut();
        let query = (**((unk.as_raw()) as *const *const IPolicyConfigVtblVis)).query_interface;
        let hr = query(unk.as_raw(), &IID_POLICY_CONFIG_WIN10, &mut raw_ifc);
        if hr.is_err() || raw_ifc.is_null() {
            return false;
        }
        let vtbl = &**(raw_ifc as *const *const IPolicyConfigVtblVis);
        let vis_hr =
            (vtbl.set_endpoint_visibility)(raw_ifc, PCWSTR(wide_id.as_ptr()), i32::from(visible));
        (vtbl.release)(raw_ifc);
        vis_hr.is_ok()
    }
}

#[cfg(not(windows))]
pub fn try_set_endpoint_visibility(_endpoint_id: &str, _visible: bool) -> bool {
    false
}

/// Switch Windows' Default Recording & Communications Microphone in `mmsys.cpl` with ZERO admin prompt
/// via COM `CPolicyConfigClient` (`IPolicyConfig::SetDefaultEndpoint`).
#[cfg(windows)]
pub fn set_windows_default_microphone(endpoint_id: &str) -> Result<(), String> {
    set_default_endpoint_for_roles(endpoint_id, &[0, 1, 2])
}

/// Puts back Windows' default mic per role (console, multimedia, communications); a `None` role
/// is left alone.
#[cfg(windows)]
pub fn set_windows_default_mic_roles(roles: &crate::mic_default::MicRoles) -> Result<(), String> {
    let mut first_err = None;
    for (role, id) in roles.iter().enumerate() {
        if let Some(id) = id
            && let Err(e) = set_default_endpoint_for_roles(id, &[role as i32])
        {
            first_err.get_or_insert(e);
        }
    }
    first_err.map_or(Ok(()), Err)
}

#[cfg(not(windows))]
pub fn set_windows_default_mic_roles(_roles: &crate::mic_default::MicRoles) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
fn set_default_endpoint_for_roles(endpoint_id: &str, roles: &[i32]) -> Result<(), String> {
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
        for &role in roles {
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
/// - Restarts `Audiosrv` only when no app is playing (`audio_check::may_restart_audio`),
/// - Refuses to install while a removal of VB-Cable waits for a Windows restart.
#[cfg(windows)]
pub fn provision_named_control_panel_mic(remote_computer_name: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let has_vb_mic = read_active_mmdevice_branch_from_registry(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture",
        "{0.0.1.00000000}",
        "",
    )
    .iter()
    .any(|e| e.is_vb_cable || e.is_winglide_cable);
    if !has_vb_mic && crate::audio_check::vb_cable_removal_pending(vb_cable_service_start()) {
        return Err(
            "VB-Cable's removal is waiting for a Windows restart. Restart Windows, then install the virtual mic again."
                .into(),
        );
    }
    let playing = apps_playing_now();
    let may_restart = crate::audio_check::may_restart_audio(&playing);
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
    let log_file = crate::config::data_dir().join("mic-provision.log");
    let ps_script = mic_provision_script(&log_file.to_string_lossy(), &label, may_restart, &playing);

    let script_path = std::env::temp_dir().join("winglide-provision-mic.ps1");
    std::fs::write(&script_path, ps_script)
        .map_err(|e| format!("Failed to write setup script: {e}"))?;

    let launch_cmd = format!(
        "Start-Process powershell.exe -Verb RunAs -ArgumentList '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\"'",
        script_path.display()
    );
    std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &launch_cmd])
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| format!("Failed to launch Control Panel mic setup: {e}"))?;

    Ok(label)
}

/// The install script's rule for each of VB-Cable's playback endpoints that is on, the same as
/// `vb_pipes::pipe_kind` and `vb_pipes::plan`. It decides one endpoint at a time, so the order
/// Windows lists them in cannot matter, and it never turns off an endpoint it cannot name. Until
/// 17 Dec 2026 the script kept the first pipe it met and turned off the rest, so an endpoint whose
/// name Windows had not written yet could be kept in place of `CABLE Input`.
const PIPE_ACTION_PS: &str = r#"function Get-PipeAction([string]$iface, [string]$desc, $formFactor, [string]$pnp, [string]$micPnp) {
    $byWinGlide = ($iface -match 'Keep Real Speakers Selected') -or ($desc -match '^\s*(WinGlide Internal Audio Pipe|WinGlide Audio Bridge)')
    $isVbCable = $byWinGlide -or ($iface -match '^\s*VB-Audio Virtual Cable\s*$') -or ($desc -match '^\s*CABLE In')
    if (-not $isVbCable) { return 'other' }
    if (($desc -replace '\s', '') -match '16ch') { return 'hide-16ch' }
    # A WinGlide name counts only where the driver does not call the endpoint a line output
    # (form factor 2), which is what CABLE In 16ch is.
    $isPipe = ($desc -match '^\s*CABLE Input') -or ($byWinGlide -and ($formFactor -ne 2))
    if (-not $isPipe) { return 'unknown' }
    if ($micPnp -and $pnp -and ($pnp -ne $micPnp)) { return 'hide-other-device' }
    return 'label'
}"#;

/// The elevated script that installs VB-Cable and names its endpoints, with its log file, the
/// microphone's label, whether it may restart Windows audio and the apps playing now filled in.
#[cfg_attr(not(windows), allow(dead_code))]
fn mic_provision_script(log_file: &str, label: &str, may_restart: bool, playing: &[String]) -> String {
    let log_str = log_file.replace('\'', "''");
    let label_esc = label.replace('\'', "''");

    let template = r#"$ErrorActionPreference = 'Stop'
$logFile = '__LOG_FILE__'
$targetLabel = '__TARGET_LABEL__'
$mayRestartAudio = $__MAY_RESTART_AUDIO__
$playingNow = '__PLAYING_NOW__'
New-Item -ItemType Directory -Force -Path (Split-Path $logFile) | Out-Null
function Write-Step([string]$msg) {
    "[$(Get-Date -Format o)] $msg" | Out-File -FilePath $logFile -Append -Encoding utf8
}
"[$(Get-Date -Format o)] === Starting WinGlide Audio & Shared Mic Provisioning for '$targetLabel' ===" | Out-File -FilePath $logFile -Encoding utf8

try {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class WinGlidePriv {
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool OpenProcessToken(IntPtr ProcessHandle, uint DesiredAccess, out IntPtr TokenHandle);
    [DllImport("advapi32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
    static extern bool LookupPrivilegeValue(string lpSystemName, string lpName, out long lpLuid);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool AdjustTokenPrivileges(IntPtr TokenHandle, bool DisableAllPrivileges, ref TOKEN_PRIVILEGES NewState, int BufferLength, IntPtr PreviousState, IntPtr ReturnLength);
    [DllImport("kernel32.dll")]
    static extern IntPtr GetCurrentProcess();
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr hObject);
    [StructLayout(LayoutKind.Sequential, Pack=4)]
    struct TOKEN_PRIVILEGES {
        public int PrivilegeCount;
        public long Luid;
        public int Attributes;
    }
    public static void EnablePrivilege(string name) {
        IntPtr hTok;
        if (!OpenProcessToken(GetCurrentProcess(), 0x0020 | 0x0008, out hTok)) return;
        try {
            long luid;
            if (LookupPrivilegeValue(null, name, out luid)) {
                TOKEN_PRIVILEGES tp = new TOKEN_PRIVILEGES { PrivilegeCount = 1, Luid = luid, Attributes = 0x00000002 };
                AdjustTokenPrivileges(hTok, false, ref tp, 0, IntPtr.Zero, IntPtr.Zero);
            }
        } finally {
            CloseHandle(hTok);
        }
    }
}
"@
    [WinGlidePriv]::EnablePrivilege('SeTakeOwnershipPrivilege')
    [WinGlidePriv]::EnablePrivilege('SeRestorePrivilege')
    [WinGlidePriv]::EnablePrivilege('SeSecurityPrivilege')
    Write-Step "Enabled SeTakeOwnershipPrivilege & SeRestorePrivilege"

    function Grant-RegKeyAccess([string]$subKeyPath) {
        $rk = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
            $subKeyPath,
            [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree,
            [System.Security.AccessControl.RegistryRights]::TakeOwnership
        )
        if ($rk) {
            $acl = $rk.GetAccessControl([System.Security.AccessControl.AccessControlSections]::Owner)
            $admins = New-Object System.Security.Principal.SecurityIdentifier('S-1-5-32-544')
            $acl.SetOwner($admins)
            $rk.SetAccessControl($acl)
            $rk.Close()
        }
        $rk2 = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
            $subKeyPath,
            [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree,
            [System.Security.AccessControl.RegistryRights]::ChangePermissions -bor [System.Security.AccessControl.RegistryRights]::ReadKey
        )
        if ($rk2) {
            $acl2 = $rk2.GetAccessControl()
            $admins = New-Object System.Security.Principal.SecurityIdentifier('S-1-5-32-544')
            $users  = New-Object System.Security.Principal.SecurityIdentifier('S-1-5-32-545')
            $rAdmin = New-Object System.Security.AccessControl.RegistryAccessRule($admins, 'FullControl', 'None', 'None', 'Allow')
            $rUsers = New-Object System.Security.AccessControl.RegistryAccessRule($users, 'SetValue,ReadKey', 'None', 'None', 'Allow')
            $acl2.SetAccessRule($rAdmin)
            $acl2.SetAccessRule($rUsers)
            $rk2.SetAccessControl($acl2)
            $rk2.Close()
        }
    }

    $capRoot = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture'
    $renRoot = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render'

    function Find-VirtualMic {
        Get-ChildItem $capRoot -ErrorAction SilentlyContinue | Where-Object {
            $p = Join-Path $_.PSPath 'Properties'
            $s = (Get-ItemProperty -Path $_.PSPath -Name DeviceState -ErrorAction SilentlyContinue).DeviceState
            $n1 = (Get-ItemProperty -Path $p -Name '{b3f8fa53-0004-438e-9003-51a46e139bfc},6' -ErrorAction SilentlyContinue).'{b3f8fa53-0004-438e-9003-51a46e139bfc},6'
            $n2 = (Get-ItemProperty -Path $p -Name '{a45c254e-df1c-4efd-8020-67d146a850e0},2' -ErrorAction SilentlyContinue).'{a45c254e-df1c-4efd-8020-67d146a850e0},2'
            # VB-Audio Virtual Cable only: 'VB-Audio|VoiceMeeter' renamed VoiceMeeter's or Hi-Fi Cable's mic.
            ($s -eq 1) -and (($n1 -match '^\s*VB-Audio Virtual Cable\s*$|^\s*Shared Laptop Microphone\s*$') -or ($n2 -match '^\s*(CABLE Output|WinGlide Mic|WinGlide Shared Mic)'))
        } | Select-Object -First 1
    }

    $found = Find-VirtualMic
    $vbStart = (Get-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Services\VBAudioVACMME' -Name Start -ErrorAction SilentlyContinue).Start
    if ((-not $found) -and ($vbStart -eq 4)) {
        # A removal of VB-Cable waits for a Windows restart; installing on top of it left the
        # driver half-installed (16 Dec 2026).
        throw "VB-Cable's removal is waiting for a Windows restart. Restart Windows, then install the virtual mic again."
    }
    if (-not $found) {
        $tmpDir = Join-Path $env:TEMP 'winglide-vbcable'
        Remove-Item -Recurse -Force $tmpDir -ErrorAction SilentlyContinue
        New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
        $zipPath = Join-Path $tmpDir 'vbcable.zip'
        Write-Step "Downloading official WHQL VB-CABLE driver..."
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -Uri 'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip' -OutFile $zipPath -UseBasicParsing
        Expand-Archive -Path $zipPath -DestinationPath $tmpDir -Force
        $setupExe = Join-Path $tmpDir 'VBCABLE_Setup_x64.exe'
        if (Test-Path $setupExe) {
            Write-Step "Installing VBCABLE_Setup_x64.exe -i -h ..."
            $proc = Start-Process -FilePath $setupExe -ArgumentList '-i','-h' -WorkingDirectory $tmpDir -Wait -PassThru
            Write-Step "Installer exit code: $($proc.ExitCode)"
            for ($k = 0; $k -lt 15; $k++) {
                Start-Sleep -Milliseconds 500
                $found = Find-VirtualMic
                if ($found) { break }
            }
        }
    }

    __PIPE_ACTION_FUNCTION__

    function Apply-FriendlyNames {
        $vm = Find-VirtualMic
        $vmPnp = $null
        if ($vm) {
            $capSub = "SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\$($vm.PSChildName)\Properties"
            Grant-RegKeyAccess $capSub
            $vmProps = Join-Path $vm.PSPath 'Properties'
            $vmPnp = (Get-ItemProperty -Path $vmProps -Name '{b3f8fa53-0004-438e-9003-51a46e139bfc},2' -ErrorAction SilentlyContinue).'{b3f8fa53-0004-438e-9003-51a46e139bfc},2'
            Set-ItemProperty -Path $vmProps -Name '{a45c254e-df1c-4efd-8020-67d146a850e0},2' -Value $targetLabel
            Set-ItemProperty -Path $vmProps -Name '{b3f8fa53-0004-438e-9003-51a46e139bfc},6' -Value 'Shared Laptop Microphone'
            Write-Step "Renamed Capture $($vm.PSChildName) -> '$targetLabel' (Shared Laptop Microphone)"
        }

        # VB-Cable's endpoints only, one at a time (Get-PipeAction): none is turned off for its
        # place in the list, and none whose name Windows has not written yet.
        Get-ChildItem $renRoot -ErrorAction SilentlyContinue | ForEach-Object {
            $ep = $_
            $st = (Get-ItemProperty -Path $ep.PSPath -Name 'DeviceState' -ErrorAction SilentlyContinue).DeviceState
            if ($st -ne 1) { return }
            $rp = Join-Path $ep.PSPath 'Properties'
            $rn1 = (Get-ItemProperty -Path $rp -Name '{b3f8fa53-0004-438e-9003-51a46e139bfc},6' -ErrorAction SilentlyContinue).'{b3f8fa53-0004-438e-9003-51a46e139bfc},6'
            $rn2 = (Get-ItemProperty -Path $rp -Name '{a45c254e-df1c-4efd-8020-67d146a850e0},2' -ErrorAction SilentlyContinue).'{a45c254e-df1c-4efd-8020-67d146a850e0},2'
            $rPnp = (Get-ItemProperty -Path $rp -Name '{b3f8fa53-0004-438e-9003-51a46e139bfc},2' -ErrorAction SilentlyContinue).'{b3f8fa53-0004-438e-9003-51a46e139bfc},2'
            $rFf = (Get-ItemProperty -Path $rp -Name '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},0' -ErrorAction SilentlyContinue).'{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},0'
            $action = Get-PipeAction $rn1 $rn2 $rFf $rPnp $vmPnp
            if ($action -eq 'hide-16ch' -or $action -eq 'hide-other-device') {
                $renBase = "SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\$($ep.PSChildName)"
                Grant-RegKeyAccess $renBase
                Set-ItemProperty -Path $ep.PSPath -Name 'DeviceState' -Value 268435457 -Type DWord
                Write-Step "Disabled '$rn2' ($($ep.PSChildName), $rPnp): $action"
            } elseif ($action -eq 'label') {
                $renSub = "SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\$($ep.PSChildName)\Properties"
                Grant-RegKeyAccess $renSub
                Set-ItemProperty -Path $rp -Name '{a45c254e-df1c-4efd-8020-67d146a850e0},2' -Value 'WinGlide Internal Audio Pipe'
                Set-ItemProperty -Path $rp -Name '{b3f8fa53-0004-438e-9003-51a46e139bfc},6' -Value 'Internal — Keep Real Speakers Selected'
                Write-Step "Relabeled Render $($ep.PSChildName) -> 'WinGlide Internal Audio Pipe'"
            } elseif ($action -eq 'unknown') {
                Write-Step "Left VB-Cable endpoint $($ep.PSChildName) as it is: not known yet which one it is ('$rn2', form factor $rFf)"
            }
        }
    }

    Apply-FriendlyNames
    if ($mayRestartAudio) {
        Write-Step "Refreshing Windows Audio Service (no app was playing)..."
        Restart-Service -Name Audiosrv -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 900
        # Re-apply AFTER Audiosrv restart so AudioEndpointBuilder never overwrites our friendly names!
        Apply-FriendlyNames
    } else {
        # Restarting cuts every app's sound and drops the temporary mutes other apps hold
        # (16 Dec 2026). WinGlide renames the endpoints live at its next audio scan instead.
        Write-Step "Left Windows audio running: $playingNow playing. Names apply at WinGlide's next audio scan; disabled pipes after a Windows restart."
    }
    Write-Step "SUCCESS: Provisioning completed"
} catch {
    Write-Step "ERROR: $($_.Exception.Message)"
    Write-Step "STACK: $($_.ScriptStackTrace)"
}
"#;

    template
        .replace("__PIPE_ACTION_FUNCTION__", PIPE_ACTION_PS)
        .replace("__LOG_FILE__", &log_str)
        .replace("__TARGET_LABEL__", &label_esc)
        .replace("__MAY_RESTART_AUDIO__", if may_restart { "true" } else { "false" })
        .replace("__PLAYING_NOW__", &playing.join(", ").replace('\'', "''"))
}

/// `Start` of the VB-Cable driver's service, `None` when it is not installed.
#[cfg(windows)]
pub fn vb_cable_service_start() -> Option<u32> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
    let sub: Vec<u16> = r"SYSTEM\CurrentControlSet\Services\VBAudioVACMME"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let name: Vec<u16> = "Start".encode_utf16().chain(std::iter::once(0)).collect();
    let mut value: u32 = 0;
    let mut cb = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            sub.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut value as *mut u32 as *mut std::ffi::c_void,
            &mut cb,
        )
    };
    (rc == 0).then_some(value)
}

#[cfg(not(windows))]
pub fn vb_cable_service_start() -> Option<u32> {
    None
}

#[cfg(not(windows))]
pub fn provision_named_control_panel_mic(remote_computer_name: &str) -> Result<String, String> {
    Ok(format!("WinGlide Mic ({remote_computer_name})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// cpal's device lists and supported-config queries ask Windows `IsFormatSupported` about 65
    /// times per device. On Windows 11 build 26300 every call leaks about two handles inside
    /// audiodg.exe for good: the 2.5 s device scan left 1.17 million handles, 3 GB of kernel
    /// pool and a hanging PC (AMRITPAL-SCAR16, 12 Dec 2026). Use `input_devices_cheap` and
    /// `output_devices_cheap`, which ask for the default format only.
    #[test]
    fn nothing_asks_windows_for_supported_formats() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let banned: Vec<String> = [
            "input_devices",
            "output_devices",
            "supported_input_configs",
            "supported_output_configs",
        ]
        .iter()
        .map(|f| format!(".{f}()"))
        .collect();
        let mut hits = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (i, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or("");
                if banned.iter().any(|b| code.contains(b.as_str())) {
                    hits.push(format!("{}:{}: {}", path.display(), i + 1, line.trim()));
                }
            }
        }
        assert!(
            hits.is_empty(),
            "these calls make audiodg.exe leak handles:\n{}",
            hits.join("\n")
        );
    }

    /// The install script decides each VB-Cable playback endpoint the way the app does
    /// (`vb_pipes`). Run in the Windows PowerShell the script runs in.
    #[cfg(windows)]
    #[test]
    fn the_install_script_decides_each_endpoint_like_the_app() {
        use crate::vb_pipes::{PipeEndpoint, PipeKind, Shown, pipe_kind};

        let script = mic_provision_script(r"C:\x\mic-provision.log", "WinGlide Mic (PEER)", false, &[]);
        assert!(!script.contains("keptPrimaryPipe"), "no endpoint is kept for its place in the list");
        assert!(
            script.contains("Get-PipeAction $rn1 $rn2 $rFf $rPnp $vmPnp"),
            "Apply-FriendlyNames asks Get-PipeAction"
        );
        let start = script
            .find("function Get-PipeAction")
            .expect("the script defines Get-PipeAction");
        let end = start + script[start..].find("\n}").expect("Get-PipeAction ends") + 2;
        let function = &script[start..end];

        const DEV: &str = r"{1}.ROOT\MEDIA\0002";
        const OLD: &str = r"{1}.ROOT\MEDIA\0000";
        // iface, desc, form factor, device, WinGlide Mic's device, what the script does
        let cases: &[(&str, &str, Option<u32>, &str, &str, &str)] = &[
            ("VB-Audio Virtual Cable", "CABLE In 16ch", Some(2), DEV, DEV, "hide-16ch"),
            ("VB-Audio Virtual Cable", "CABLE In 16 Ch", None, DEV, DEV, "hide-16ch"),
            ("VB-Audio Virtual Cable", "CABLE Input", Some(1), DEV, DEV, "label"),
            ("VB-Audio Virtual Cable", "CABLE Input", Some(2), DEV, DEV, "label"),
            // Mid-install, before Windows has written the names (17 Dec 2026).
            ("VB-Audio Virtual Cable", "", None, DEV, DEV, "unknown"),
            ("VB-Audio Virtual Cable", "", Some(2), DEV, DEV, "unknown"),
            ("Internal - Keep Real Speakers Selected", "WinGlide Audio Bridge", Some(1), DEV, DEV, "label"),
            ("Internal - Keep Real Speakers Selected", "WinGlide Internal Audio Pipe", Some(2), DEV, DEV, "unknown"),
            ("VB-Audio Virtual Cable", "CABLE Input", Some(1), OLD, DEV, "hide-other-device"),
            ("VB-Audio Virtual Cable", "CABLE Input", Some(1), OLD, "", "label"),
            ("Realtek(R) Audio", "Speakers", Some(1), "x", DEV, "other"),
            ("Realtek(R) Audio", "Internal Speakers", Some(1), "x", DEV, "other"),
            ("VB-Audio VoiceMeeter VAIO", "VoiceMeeter Input", Some(1), "x", DEV, "other"),
        ];

        let tmp = std::env::temp_dir();
        let script_path = tmp.join(format!("winglide-provision-check-{}.ps1", std::process::id()));
        let cases_path = tmp.join(format!("winglide-pipe-action-{}.ps1", std::process::id()));
        std::fs::write(&script_path, &script).unwrap();
        // The whole script parses, then the rule answers every case.
        let mut ps = format!(
            "$errs = $null\n[void][System.Management.Automation.Language.Parser]::ParseFile('{}', [ref]$null, [ref]$errs)\n\"parse errors: $($errs.Count)\"\n$errs | ForEach-Object {{ $_.Message }}\n{function}\n",
            script_path.display()
        );
        for (iface, desc, ff, dev, mic, _) in cases {
            let ff = ff.map_or("$null".to_string(), |f| f.to_string());
            ps.push_str(&format!("Get-PipeAction '{iface}' '{desc}' {ff} '{dev}' '{mic}'\n"));
        }
        std::fs::write(&cases_path, &ps).unwrap();
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&cases_path)
            .output();
        let _ = std::fs::remove_file(&cases_path);
        let _ = std::fs::remove_file(&script_path);
        let out = out.expect("powershell.exe runs");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let got: Vec<&str> = stdout.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let mut want: Vec<&str> = vec!["parse errors: 0"];
        want.extend(cases.iter().map(|c| c.5));
        assert_eq!(got, want, "stderr: {}", String::from_utf8_lossy(&out.stderr));

        // And the app reads every one of them the same way.
        for (iface, desc, ff, dev, _, action) in cases {
            if *action == "other" {
                assert!(!crate::audio_check::is_vb_cable_endpoint(desc, iface), "{desc} / {iface}");
                continue;
            }
            let ep = PipeEndpoint {
                id: "{0.0.0.00000000}.{x}".into(),
                desc: (*desc).into(),
                iface: (*iface).into(),
                pnp: Some((*dev).into()),
                shown: Shown::On,
                channels: None,
                form_factor: *ff,
            };
            let kind = match *action {
                "hide-16ch" => PipeKind::Wide,
                "unknown" => PipeKind::Unknown,
                _ => PipeKind::Stereo,
            };
            assert_eq!(pipe_kind(&ep), kind, "{desc} / {iface} / {ff:?}");
        }
    }

    #[test]
    fn a_users_virtual_speaker_is_not_a_virtual_cable() {
        // Seen on AMRITPAL-PREDAT, 16 Dec 2026: these are speakers people listen through.
        assert!(!is_virtual_cable_name(
            "SteelSeries Sonar - Gaming (SteelSeries Sonar Virtual Audio Device)"
        ));
        assert!(!is_virtual_cable_name(
            "Speakers (NVIDIA Virtual Audio Device (Wave Extensible) (WDM))"
        ));
        // Muzychenko's Virtual Audio Cable still is one.
        assert!(is_virtual_cable_name("Line 1 (Virtual Audio Cable)"));
        assert!(is_virtual_cable_name("CABLE Output (VB-Audio Virtual Cable)"));
    }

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
        // Playback fades in over 5 ms (240 samples at 48 kHz) so starting never clicks.
        let mut s = 0.0;
        for _ in 0..240 {
            s = ring.pop_mono();
        }
        assert!((s - (12000.0 / 32768.0)).abs() < 0.02, "full level after the fade-in, got {s}");
    }

    #[test]
    fn stereo_speaker_jitter_ring_preserves_channels_and_bounds_latency() {
        let mut ring = StereoPlayoutJitterRing::new(48_000, 48_000);
        // 5 ms stereo frame (240 L/R pairs = 480 i16 samples): L=+16000, R=-8000
        let mut frame = Vec::with_capacity(480);
        for _ in 0..240 {
            frame.push(16000i16);
            frame.push(-8000i16);
        }
        // Push 200 ms (40 x 5ms packets) -> must cap at <= 95 ms (4560 frames)
        for _ in 0..40 {
            let lvl = ring.push_pcm_i16(48_000, 2, 48_000, &frame);
            assert!(lvl > 0);
        }
        assert!(!ring.buffering);
        assert!(ring.queue.len() <= 4560);
        let (l, r) = ring.pop_stereo();
        assert!((l - (16000.0 / 32768.0)).abs() < 0.01, "L={l}");
        assert!((r - (-8000.0 / 32768.0)).abs() < 0.01, "R={r}");
    }

    #[test]
    fn vcable_selector_prefers_stereo_pipe_over_renamed_16ch_pipe() {
        let devices = vec![
            ("Speakers (Realtek(R) Audio)".to_string(), 2),
            (
                "WinGlide Internal Audio Pipe (VB-Audio Virtual Cable)".to_string(),
                16,
            ),
            (
                "WinGlide Internal Audio Pipe (VB-Audio Virtual Cable)".to_string(),
                2,
            ),
        ];
        assert_eq!(select_vcable_candidate_index(&devices), Some(2));

        let fallback_only_16 = vec![(
            "WinGlide Internal Audio Pipe (VB-Audio Virtual Cable)".to_string(),
            16,
        )];
        assert_eq!(select_vcable_candidate_index(&fallback_only_16), Some(0));
    }

    #[test]
    fn pnp_numbered_audio_name_matches_registry_name_without_reopen_loop() {
        // Seen on AMRITPAL-SCAR16, 20 Dec 2026: cpal returns `Speakers (2- Realtek(R) Audio)`
        // from PKEY_Device_FriendlyName while MMDevices registry omits `"2- "` and yields
        // `Speakers (Realtek(R) Audio)`. Treating them as different reopened SpeakerPlayoutStream
        // on every coordinator loop tick, blocking Ethernet/mouse for 350–3000 ms and leaking
        // handles into audiodg.exe.
        assert!(same_audio_device_base_name(
            "Speakers (2- Realtek(R) Audio)",
            "Speakers (Realtek(R) Audio)"
        ));
        assert!(same_audio_device_base_name(
            "Microphone Array (2- Realtek(R) Audio)",
            "Microphone Array (Realtek(R) Audio)"
        ));
        // Two genuinely distinct numbered USB devices must remain distinct.
        assert!(!same_audio_device_base_name(
            "Speakers (2- USB Audio Device)",
            "Speakers (3- USB Audio Device)"
        ));
        assert!(!same_audio_device_base_name(
            "Speakers (2- Realtek(R) Audio)",
            "Echo Cancelling Speakerphone (Poly Sync 20-M)"
        ));

        let realtek_id = "{0.0.0.00000000}.{e0a53db3-469d-4b2d-bc2c-3ee55f4879dd}";
        let poly_id = "{0.0.0.00000000}.{2def4377-b468-47b0-a2d3-75ac5e42c450}";

        // Same canonical endpoint ID must NEVER trigger reopen even if display names diverge.
        assert!(!default_endpoint_changed(
            "default",
            Some(realtek_id),
            Some(realtek_id),
            "Speakers (2- Realtek(R) Audio)",
            "Speakers (Realtek(R) Audio)",
            true,
        ));
        // Even without endpoint IDs (fallback), the `"2- "` prefix difference must not reopen.
        assert!(!default_endpoint_changed(
            "default",
            None,
            None,
            "Speakers (2- Realtek(R) Audio)",
            "Speakers (Realtek(R) Audio)",
            true,
        ));
        // Genuine switch from Realtek to Poly Sync 20-M MUST reopen once.
        assert!(default_endpoint_changed(
            "default",
            Some(realtek_id),
            Some(poly_id),
            "Speakers (2- Realtek(R) Audio)",
            "Echo Cancelling Speakerphone (Poly Sync 20-M)",
            true,
        ));
        // Explicit non-default speaker target ignores Windows default changes.
        assert!(!default_endpoint_changed(
            "Speakers (2- Realtek(R) Audio)",
            Some(realtek_id),
            Some(poly_id),
            "Speakers (2- Realtek(R) Audio)",
            "Echo Cancelling Speakerphone (Poly Sync 20-M)",
            true,
        ));
        // Temporary VB-Cable default hijack must never force reopening onto VB-Cable.
        assert!(!default_endpoint_changed(
            "default",
            Some(realtek_id),
            Some("{0.0.0.00000000}.{10271f89-1da6-449b-b970-42571e6767c0}"),
            "Speakers (2- Realtek(R) Audio)",
            "WinGlide Audio Bridge (VB-Audio Virtual Cable)",
            true,
        ));
    }
}
