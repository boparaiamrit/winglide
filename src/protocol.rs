//! Wire protocol messages for UDP LAN discovery, TCP 6-digit pairing, and encrypted
//! ChaCha20-Poly1305 input/audio/ownership links across up to 3+ Windows laptops.
//!
//! Real-time hot-path messages (`MouseMove`, `Key`, `MouseButton`, `MouseWheel`, `AudioFrame`)
//! use compact binary tags (`0xB1..=0xB5`) with zero JSON/base64 overhead, while control-plane
//! messages (`Hello`, `Welcome`, `Focus`, `Switch`, `Clipboard`, …) use self-describing JSON.

use crate::config::MicShareMode;
use crate::crypto::{FrameOpener, FrameSealer};
use crate::edge::{MonitorRect, Side};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::TcpStream;

pub const MAX_CLIPBOARD_FRAME: usize = 10 * 1024 * 1024;
/// Capability bitmask advertised in `Hello` / `Welcome` so newer features never break older peers.
pub const PROTO_CAPS_V050: u32 = 0x0001;
/// Advertises `v0.5.1+` strict Virtual-Mic-Only routing (never falls back to physical speakers -> zero desk echo).
pub const PROTO_CAPS_NO_SPEAKER_ECHO: u32 = 0x0002;
/// Advertises `v0.6.0+` remote app reload & 1-click peer binary hot-update support.
pub const PROTO_CAPS_V060: u32 = 0x0004;
/// Advertises `v0.7.0+` native Windows OLE `SHDoDragDrop` cross-screen folder carry.
pub const PROTO_CAPS_V070: u32 = 0x0008;
/// Advertises `v0.9.0+` native Windows 11 on-demand shared webcam (`WinGlide Camera`).
pub const PROTO_CAPS_V090_WEBCAM: u32 = 0x0010;
/// Advertises `v0.10.0+` 48 kHz stereo WASAPI loopback shared speaker.
pub const PROTO_CAPS_V010_SPEAKER: u32 = 0x0020;
/// Advertises `v0.10.7+` `SpeakerVolumeKey`: volume keys pressed on the sending PC act on the
/// receiving PC's speaker.
pub const PROTO_CAPS_V0107_SPEAKER_KEYS: u32 = 0x0040;

const BIN_MOUSE_MOVE: u8 = 0xB1;
const BIN_KEY: u8 = 0xB2;
const BIN_MOUSE_BTN: u8 = 0xB3;
const BIN_MOUSE_WHEEL: u8 = 0xB4;
const BIN_AUDIO_PCM: u8 = 0xB5;
const BIN_BEAM_CHUNK: u8 = 0xB6;
const BIN_VIDEO_JPEG: u8 = 0xB7;
const BIN_SPEAKER_PCM: u8 = 0xB8;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseBtn {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

impl MouseBtn {
    pub(crate) fn to_u8(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Right => 1,
            Self::Middle => 2,
            Self::Back => 3,
            Self::Forward => 4,
        }
    }

    pub(crate) fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Left),
            1 => Some(Self::Right),
            2 => Some(Self::Middle),
            3 => Some(Self::Back),
            4 => Some(Self::Forward),
            _ => None,
        }
    }
}

/// UDP broadcast beacon on port 24840 every 2 seconds.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiscoveryBeacon {
    pub magic: String,
    pub name: String,
    pub port: u16,
    /// Present only while a 6-digit pairing code is actively displayed on this laptop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
}

/// Unencrypted framing used strictly on the ephemeral pairing exchange.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PairWireMsg {
    HostHello {
        pair_id: String,
        name: String,
        port: u16,
    },
    PairStart {
        pair_id: String,
        nonce: String,
        share: String,
        id: String,
        name: String,
        port: u16,
        #[serde(default)]
        hw_mac: String,
    },
    PairAnswer {
        ok: bool,
        #[serde(default)]
        share: String,
        #[serde(default)]
        tag: String,
        #[serde(default)]
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        port: u16,
        #[serde(default)]
        hw_mac: String,
        #[serde(default)]
        error: String,
    },
    PairConfirm {
        pair_id: String,
        tag: String,
    },
    PairDone {
        ok: bool,
        #[serde(default)]
        tag: String,
        #[serde(default)]
        error: String,
    },
}

/// Live diagnostic summary exchanged between connected laptops for dual-PC debugging.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PeerDiagReport {
    pub version: String,
    pub machine_name: String,
    pub mic_share_mode: String,
    pub mic_tx_active: bool,
    pub mic_tx_device: String,
    pub mic_rx_active: bool,
    pub mic_rx_sink: String,
    pub default_mic_name: String,
    pub virtual_mic_name: Option<String>,
    pub virtual_mic_is_default: bool,
    #[serde(default)]
    pub physical_mics: Vec<String>,
    #[serde(default)]
    pub mic_input_source: String,
    #[serde(default)]
    pub physical_speakers: Vec<String>,
    #[serde(default)]
    pub default_speaker_name: String,
    #[serde(default)]
    pub speaker_output_target: String,
    #[serde(default)]
    pub speaker_rx_sink: String,
    #[serde(default)]
    pub cameras: Vec<String>,
    #[serde(default)]
    pub cam_input_source: String,
    #[serde(default)]
    pub mic_tx_level: u32,
    #[serde(default)]
    pub mic_rx_level: u32,
    #[serde(default)]
    pub mic_tx_error: String,
    #[serde(default)]
    pub speaker_tx_active: bool,
    #[serde(default)]
    pub speaker_tx_local_muted: bool,
    #[serde(default)]
    pub speaker_tx_level: u32,
    #[serde(default)]
    pub speaker_rx_active: bool,
    #[serde(default)]
    pub speaker_rx_level: u32,
    #[serde(default)]
    pub speaker_error: String,
    #[serde(default)]
    pub cam_vcam_active: bool,
    #[serde(default)]
    pub cam_rx_active: bool,
    #[serde(default)]
    pub cam_error: String,
    #[serde(default)]
    pub audio_diag: Vec<String>,
    #[serde(default)]
    pub last_self_test: String,
    pub logs: Vec<String>,
}

/// Encrypted AEAD messages carried over authenticated WinGlide links.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireMsg {
    Hello {
        version: u8,
        id: String,
        name: String,
        port: u16,
        #[serde(default)]
        hw_mac: String,
        #[serde(default)]
        monitors: Vec<MonitorRect>,
        #[serde(default)]
        paired_ids: Vec<String>,
        #[serde(default)]
        proto_caps: u32,
    },
    Welcome {
        version: u8,
        id: String,
        name: String,
        accepts: bool,
        #[serde(default)]
        monitors: Vec<MonitorRect>,
        #[serde(default)]
        paired_ids: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(default)]
        proto_caps: u32,
    },
    Arrangement {
        side_facing_you: Option<Side>,
        set_at: u64,
        by: String,
        #[serde(default)]
        paired_ids: Vec<String>,
    },
    Focus {
        route: u64,
        target: String,
        #[serde(default)]
        arrival_side: Option<Side>,
        #[serde(default)]
        offset: f32,
        #[serde(default)]
        resistance_px: u32,
        #[serde(default)]
        owner_dpi: u32,
        #[serde(default)]
        reach: Vec<String>,
    },
    Accept {
        route: u64,
    },
    Refuse {
        route: u64,
        reason: String,
    },
    Switch {
        route: u64,
        next: String,
        #[serde(default)]
        arrival_side: Option<Side>,
        #[serde(default)]
        offset: f32,
    },
    AcceptsUpdate {
        accepts: bool,
    },
    MonitorsUpdate {
        monitors: Vec<MonitorRect>,
    },
    /// Automatic Mac-style Continuity upgrade: exchanges UDP Fast-Lane port + Wi-Fi Direct / P2P candidate IPs.
    DirectLinkOffer {
        udp_port: u16,
        #[serde(default)]
        candidates: Vec<(String, String)>,
        #[serde(default)]
        wfd_ssid: String,
    },
    Key {
        seq: u64,
        vk: u16,
        scan: u16,
        extended: bool,
        down: bool,
    },
    MouseMove {
        seq: u64,
        dx: i32,
        dy: i32,
    },
    MouseButton {
        seq: u64,
        button: MouseBtn,
        down: bool,
    },
    MouseWheel {
        seq: u64,
        horizontal: bool,
        delta: i32,
    },
    AudioFrame {
        sample_rate: u16,
        samples: Vec<i16>,
    },
    /// On-demand webcam activation signal sent by the receiver when an app opens/closes "WinGlide Camera".
    CameraDemand {
        active: bool,
        width: u16,
        height: u16,
        fps: u8,
    },
    /// Remote camera mode sync: `enable` asks the peer to share its webcam on demand;
    /// `receive_from_sender` tells the peer we are offering our webcam so it can expose WinGlide Camera.
    RequestRemoteCam {
        enable: bool,
        #[serde(default)]
        receive_from_sender: bool,
    },
    /// Compact binary JPEG video frame (zero JSON/base64 overhead).
    CameraFrame {
        seq: u32,
        width: u16,
        height: u16,
        jpeg: Vec<u8>,
    },
    /// Remote speaker mode sync: `ask_peer_to_stream` asks the peer to stream its system audio
    /// to our attached speaker; `stream_to_peer` tells the peer we are streaming to its speaker.
    RequestRemoteSpeaker {
        ask_peer_to_stream: bool,
        #[serde(default)]
        stream_to_peer: bool,
    },
    /// Remotely switch which speaker (`"speaker"`), mic (`"mic"`), or webcam (`"cam"`) the peer uses.
    SetRemoteDevice {
        kind: String,
        device: String,
    },
    /// Compact 48 kHz stereo PCM system-audio frame (5 ms = 960 B -> fits in 1 UDP datagram!).
    SpeakerFrame {
        sample_rate: u16,
        channels: u8,
        seq: u32,
        samples: Vec<i16>,
    },
    /// A volume key (mute, down, up) pressed on the PC whose sound is shared, applied on the PC
    /// playing it (`v0.10.7+`). Receivers accept only volume keys, only from the peer they play.
    SpeakerVolumeKey {
        vk: u16,
        scan: u16,
        extended: bool,
        down: bool,
    },
    Clipboard {
        hash: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// Raw RGBA from v0.10.3 and older senders (base64); only received now.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image_zlib_b64: Option<String>,
        /// PNG or JPEG file bytes (base64), v0.10.4+. Older peers ignore the field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image_file_b64: Option<String>,
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
    },
    /// Seamless cross-laptop Folder & Multi-File Beam protocol (chunked + atomic staging).
    BeamStart {
        transfer_id: u64,
        from_name: String,
        title: String,
        file_count: u32,
        total_bytes: u64,
        #[serde(default)]
        is_folder: bool,
        #[serde(default)]
        is_clipboard: bool,
        #[serde(default)]
        is_live_drag: bool,
        #[serde(default)]
        is_app_update: bool,
    },
    BeamDir {
        transfer_id: u64,
        rel_path: String,
    },
    BeamChunk {
        transfer_id: u64,
        rel_path: String,
        data: Vec<u8>,
    },
    BeamComplete {
        transfer_id: u64,
    },
    BeamCancel {
        transfer_id: u64,
        reason: String,
    },
    /// Live cross-screen floating drag ghost & native Windows OLE `SHDoDragDrop` lifecycle (`v0.5.0+` / `v0.7.0+`).
    LiveDragEnter {
        transfer_id: u64,
        from_name: String,
        title: String,
        file_count: u32,
        total_bytes: u64,
        is_folder: bool,
        #[serde(default)]
        root_entries: Vec<(String, bool)>,
    },
    LiveDragDrop {
        transfer_id: u64,
    },
    LiveDragCancel {
        transfer_id: u64,
    },
    /// Remote microphone pull request (`Use <Peer>'s Mic Here`) + live cross-PC diagnostics (`v0.5.0+`).
    RequestPeerMic {
        mode: MicShareMode,
    },
    PeerDiag {
        report: PeerDiagReport,
    },
    /// Authenticated peer-to-peer safe audio diagnostic / repair command (`v0.10.13+`):
    /// `"run_mic_selftest"`, `"repair_audio"`, `"unmute_speaker"`, `"refresh_diag"`.
    RemoteAudioAction {
        action: String,
    },
    ReloadApp,
    Ping {
        probe_id: u64,
        sent_us: u64,
    },
    Pong {
        probe_id: u64,
        sent_us: u64,
    },
    Ack {
        seq: u64,
        held_us: u32,
    },
    #[serde(other)]
    Unknown,
}

pub fn encode_wire_payload(msg: &WireMsg, out: &mut Vec<u8>) -> Result<(), String> {
    out.clear();
    match msg {
        WireMsg::MouseMove { seq, dx, dy } => {
            out.reserve(17);
            out.push(BIN_MOUSE_MOVE);
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&dx.to_le_bytes());
            out.extend_from_slice(&dy.to_le_bytes());
            Ok(())
        }
        WireMsg::Key {
            seq,
            vk,
            scan,
            extended,
            down,
        } => {
            out.reserve(14);
            out.push(BIN_KEY);
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&vk.to_le_bytes());
            out.extend_from_slice(&scan.to_le_bytes());
            let flags = (if *down { 1u8 } else { 0u8 }) | (if *extended { 2u8 } else { 0u8 });
            out.push(flags);
            Ok(())
        }
        WireMsg::MouseButton { seq, button, down } => {
            out.reserve(11);
            out.push(BIN_MOUSE_BTN);
            out.extend_from_slice(&seq.to_le_bytes());
            out.push(button.to_u8());
            out.push(u8::from(*down));
            Ok(())
        }
        WireMsg::MouseWheel {
            seq,
            horizontal,
            delta,
        } => {
            out.reserve(14);
            out.push(BIN_MOUSE_WHEEL);
            out.extend_from_slice(&seq.to_le_bytes());
            out.push(u8::from(*horizontal));
            out.extend_from_slice(&delta.to_le_bytes());
            Ok(())
        }
        WireMsg::AudioFrame {
            sample_rate,
            samples,
        } => {
            out.reserve(3 + samples.len() * 2);
            out.push(BIN_AUDIO_PCM);
            out.extend_from_slice(&sample_rate.to_le_bytes());
            for &s in samples {
                out.extend_from_slice(&s.to_le_bytes());
            }
            Ok(())
        }
        WireMsg::BeamChunk {
            transfer_id,
            rel_path,
            data,
        } => {
            let pb = rel_path.as_bytes();
            if pb.len() > u16::MAX as usize {
                return Err("Beam relative path too long".into());
            }
            out.reserve(11 + pb.len() + data.len());
            out.push(BIN_BEAM_CHUNK);
            out.extend_from_slice(&transfer_id.to_le_bytes());
            out.extend_from_slice(&(pb.len() as u16).to_le_bytes());
            out.extend_from_slice(pb);
            out.extend_from_slice(data);
            Ok(())
        }
        WireMsg::CameraFrame {
            seq,
            width,
            height,
            jpeg,
        } => {
            out.reserve(9 + jpeg.len());
            out.push(BIN_VIDEO_JPEG);
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&width.to_le_bytes());
            out.extend_from_slice(&height.to_le_bytes());
            out.extend_from_slice(jpeg);
            Ok(())
        }
        WireMsg::SpeakerFrame {
            sample_rate,
            channels,
            seq,
            samples,
        } => {
            out.reserve(8 + samples.len() * 2);
            out.push(BIN_SPEAKER_PCM);
            out.extend_from_slice(&sample_rate.to_le_bytes());
            out.push(*channels);
            out.extend_from_slice(&seq.to_le_bytes());
            for &s in samples {
                out.extend_from_slice(&s.to_le_bytes());
            }
            Ok(())
        }
        _ => serde_json::to_writer(out, msg).map_err(|e| format!("Serialize error: {e}")),
    }
}

pub fn decode_wire_payload(plain: &[u8]) -> Result<WireMsg, String> {
    let Some(&tag) = plain.first() else {
        return Err("Empty wire payload".into());
    };
    match tag {
        BIN_MOUSE_MOVE if plain.len() == 17 => Ok(WireMsg::MouseMove {
            seq: u64::from_le_bytes(plain[1..9].try_into().unwrap()),
            dx: i32::from_le_bytes(plain[9..13].try_into().unwrap()),
            dy: i32::from_le_bytes(plain[13..17].try_into().unwrap()),
        }),
        BIN_KEY if plain.len() == 14 => {
            let flags = plain[13];
            Ok(WireMsg::Key {
                seq: u64::from_le_bytes(plain[1..9].try_into().unwrap()),
                vk: u16::from_le_bytes(plain[9..11].try_into().unwrap()),
                scan: u16::from_le_bytes(plain[11..13].try_into().unwrap()),
                down: (flags & 1) != 0,
                extended: (flags & 2) != 0,
            })
        }
        BIN_MOUSE_BTN if plain.len() == 11 => {
            let button = MouseBtn::from_u8(plain[9]).ok_or("Unknown binary MouseBtn")?;
            Ok(WireMsg::MouseButton {
                seq: u64::from_le_bytes(plain[1..9].try_into().unwrap()),
                button,
                down: plain[10] != 0,
            })
        }
        BIN_MOUSE_WHEEL if plain.len() == 14 => Ok(WireMsg::MouseWheel {
            seq: u64::from_le_bytes(plain[1..9].try_into().unwrap()),
            horizontal: plain[9] != 0,
            delta: i32::from_le_bytes(plain[10..14].try_into().unwrap()),
        }),
        BIN_AUDIO_PCM if plain.len() >= 3 && (plain.len() - 3) % 2 == 0 => {
            let sample_rate = u16::from_le_bytes(plain[1..3].try_into().unwrap());
            let count = (plain.len() - 3) / 2;
            let mut samples = Vec::with_capacity(count);
            for chunk in plain[3..].chunks_exact(2) {
                samples.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
            Ok(WireMsg::AudioFrame {
                sample_rate,
                samples,
            })
        }
        BIN_BEAM_CHUNK if plain.len() >= 11 => {
            let transfer_id = u64::from_le_bytes(plain[1..9].try_into().unwrap());
            let plen = u16::from_le_bytes(plain[9..11].try_into().unwrap()) as usize;
            if plain.len() < 11 + plen {
                return Err("Truncated BeamChunk path".into());
            }
            let rel_path = std::str::from_utf8(&plain[11..11 + plen])
                .map_err(|_| "Invalid UTF-8 in BeamChunk path")?
                .to_string();
            let data = plain[11 + plen..].to_vec();
            Ok(WireMsg::BeamChunk {
                transfer_id,
                rel_path,
                data,
            })
        }
        BIN_VIDEO_JPEG if plain.len() >= 9 => Ok(WireMsg::CameraFrame {
            seq: u32::from_le_bytes(plain[1..5].try_into().unwrap()),
            width: u16::from_le_bytes(plain[5..7].try_into().unwrap()),
            height: u16::from_le_bytes(plain[7..9].try_into().unwrap()),
            jpeg: plain[9..].to_vec(),
        }),
        BIN_SPEAKER_PCM if plain.len() >= 8 && (plain.len() - 8).is_multiple_of(2) => {
            let sample_rate = u16::from_le_bytes([plain[1], plain[2]]);
            let channels = plain[3];
            let seq = u32::from_le_bytes(plain[4..8].try_into().unwrap());
            let mut samples = Vec::with_capacity((plain.len() - 8) / 2);
            for chunk in plain[8..].chunks_exact(2) {
                samples.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
            Ok(WireMsg::SpeakerFrame {
                sample_rate,
                channels,
                seq,
                samples,
            })
        }
        _ => serde_json::from_slice(plain).map_err(|e| format!("Malformed wire JSON: {e}")),
    }
}

pub fn write_encrypted_msg(
    stream: &mut TcpStream,
    sealer: &mut FrameSealer,
    msg: &WireMsg,
) -> Result<(), String> {
    let mut plain = Vec::with_capacity(64);
    encode_wire_payload(msg, &mut plain)?;
    let frame = sealer.seal(&plain)?;
    stream
        .write_all(&frame)
        .map_err(|e| format!("Socket write failed: {e}"))
}

pub fn write_encrypted_msg_reuse(
    stream: &mut TcpStream,
    sealer: &mut FrameSealer,
    msg: &WireMsg,
    plain_buf: &mut Vec<u8>,
) -> Result<(), String> {
    encode_wire_payload(msg, plain_buf)?;
    let frame = sealer.seal(plain_buf)?;
    stream
        .write_all(&frame)
        .map_err(|e| format!("Socket write failed: {e}"))
}

pub fn read_encrypted_msg(
    stream: &mut TcpStream,
    opener: &mut FrameOpener,
    max_body: usize,
) -> Result<WireMsg, String> {
    let mut scratch = Vec::new();
    read_encrypted_msg_reuse(stream, opener, max_body, &mut scratch)
}

pub fn read_encrypted_msg_reuse(
    stream: &mut TcpStream,
    opener: &mut FrameOpener,
    max_body: usize,
    body: &mut Vec<u8>,
) -> Result<WireMsg, String> {
    let mut len_buf = [0u8; 4];
    stream
        .read_exact(&mut len_buf)
        .map_err(|e| format!("Socket read closed: {e}"))?;
    let body_len = u32::from_be_bytes(len_buf) as usize;
    if !(20..=max_body).contains(&body_len) {
        return Err(format!("Frame length {body_len} out of bounds"));
    }
    body.resize(body_len, 0);
    stream
        .read_exact(body)
        .map_err(|e| format!("Socket frame truncated: {e}"))?;
    let counter = u32::from_be_bytes(body[0..4].try_into().unwrap());
    let plain = opener.open(counter, &body[4..])?;
    decode_wire_payload(&plain)
}

pub fn write_pair_msg(stream: &mut TcpStream, msg: &PairWireMsg) -> Result<(), String> {
    let data = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    if data.is_empty() || data.len() > 2048 {
        return Err("Pair message size out of bounds".into());
    }
    let mut frame = Vec::with_capacity(4 + data.len());
    frame.extend_from_slice(&(data.len() as u32).to_be_bytes());
    frame.extend_from_slice(&data);
    stream.write_all(&frame).map_err(|e| e.to_string())
}

pub fn read_pair_msg(stream: &mut TcpStream) -> Result<PairWireMsg, String> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).map_err(|e| e.to_string())?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if !(2..=2048).contains(&len) {
        return Err("Invalid pair frame length".into());
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).map_err(|e| e.to_string())?;
    serde_json::from_slice(&buf).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_hotpath_and_audio_frames_roundtrip_without_json() {
        let mut buf = Vec::new();
        encode_wire_payload(
            &WireMsg::MouseMove {
                seq: 99,
                dx: -14,
                dy: 27,
            },
            &mut buf,
        )
        .unwrap();
        assert_eq!(buf.len(), 17);
        match decode_wire_payload(&buf).unwrap() {
            WireMsg::MouseMove { seq, dx, dy } => assert_eq!((seq, dx, dy), (99, -14, 27)),
            other => panic!("Unexpected {other:?}"),
        }

        encode_wire_payload(
            &WireMsg::AudioFrame {
                sample_rate: 24_000,
                samples: vec![-3200, 0, 8192],
            },
            &mut buf,
        )
        .unwrap();
        assert_eq!(buf.len(), 9);
        match decode_wire_payload(&buf).unwrap() {
            WireMsg::AudioFrame {
                sample_rate,
                samples,
            } => {
                assert_eq!(sample_rate, 24_000);
                assert_eq!(samples, vec![-3200, 0, 8192]);
            }
            other => panic!("Unexpected {other:?}"),
        }

        let fake_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4, 0xFF, 0xD9];
        encode_wire_payload(
            &WireMsg::CameraFrame {
                seq: 42,
                width: 1280,
                height: 720,
                jpeg: fake_jpeg.clone(),
            },
            &mut buf,
        )
        .unwrap();
        assert_eq!(buf[0], BIN_VIDEO_JPEG);
        assert_eq!(buf.len(), 9 + fake_jpeg.len());
        match decode_wire_payload(&buf).unwrap() {
            WireMsg::CameraFrame {
                seq,
                width,
                height,
                jpeg,
            } => {
                assert_eq!((seq, width, height), (42, 1280, 720));
                assert_eq!(jpeg, fake_jpeg);
            }
            other => panic!("Unexpected {other:?}"),
        }

        encode_wire_payload(
            &WireMsg::SpeakerFrame {
                sample_rate: 48_000,
                channels: 2,
                seq: 777,
                samples: vec![12000, -12000, 4000, -4000],
            },
            &mut buf,
        )
        .unwrap();
        assert_eq!(buf[0], BIN_SPEAKER_PCM);
        assert_eq!(buf.len(), 8 + 8);
        match decode_wire_payload(&buf).unwrap() {
            WireMsg::SpeakerFrame {
                sample_rate,
                channels,
                seq,
                samples,
            } => {
                assert_eq!((sample_rate, channels, seq), (48_000, 2, 777));
                assert_eq!(samples, vec![12000, -12000, 4000, -4000]);
            }
            other => panic!("Unexpected {other:?}"),
        }
    }
}
