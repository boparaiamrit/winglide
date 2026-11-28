//! Wire protocol messages for UDP LAN discovery, TCP 6-digit pairing, and encrypted
//! ChaCha20-Poly1305 input/ownership links across up to 3+ Windows laptops.

use crate::crypto::{FrameOpener, FrameSealer};
use crate::edge::{MonitorRect, Side};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::TcpStream;

pub const MAX_CLIPBOARD_FRAME: usize = 10 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseBtn {
    Left,
    Right,
    Middle,
    Back,
    Forward,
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

/// Unencrypted framing used strictly on the ephemeral pairing exchange (`PAIR` magic on TCP port).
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
    },
    /// Mirrors screen arrangement: if Laptop A puts Laptop B on `Right`, B puts A on `Left`.
    Arrangement {
        side_facing_you: Option<Side>,
        set_at: u64,
        by: String,
        #[serde(default)]
        paired_ids: Vec<String>,
    },
    /// Initiator requests or updates ownership (`target == responder_id`), or releases (`target != responder_id`).
    Focus {
        route: u64,
        target: String,
        #[serde(default)]
        arrival_side: Option<Side>,
        #[serde(default)]
        offset: f32,
        #[serde(default)]
        resistance_px: u32,
        /// Peer IDs that the owner can directly hop to from the driven machine (enables A -> B -> C!).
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
    /// Driven responder asks owner to return input home (`next == owner_id`) or hop to Laptop 3 (`next == peer_c_id`).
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
    Clipboard {
        hash: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image_zlib_b64: Option<String>,
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
    },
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
}

pub fn write_encrypted_msg(
    stream: &mut TcpStream,
    sealer: &mut FrameSealer,
    msg: &WireMsg,
) -> Result<(), String> {
    let json = serde_json::to_vec(msg).map_err(|e| format!("Serialize error: {e}"))?;
    let frame = sealer.seal(&json)?;
    stream
        .write_all(&frame)
        .map_err(|e| format!("Socket write failed: {e}"))
}

pub fn read_encrypted_msg(
    stream: &mut TcpStream,
    opener: &mut FrameOpener,
    max_body: usize,
) -> Result<WireMsg, String> {
    let mut len_buf = [0u8; 4];
    stream
        .read_exact(&mut len_buf)
        .map_err(|e| format!("Socket read closed: {e}"))?;
    let body_len = u32::from_be_bytes(len_buf) as usize;
    if !(20..=max_body).contains(&body_len) {
        return Err(format!("Frame length {body_len} out of bounds"));
    }
    let mut body = vec![0u8; body_len];
    stream
        .read_exact(&mut body)
        .map_err(|e| format!("Socket frame truncated: {e}"))?;
    let counter = u32::from_be_bytes(body[0..4].try_into().unwrap());
    let plain = opener.open(counter, &body[4..])?;
    serde_json::from_slice(&plain).map_err(|e| format!("Malformed wire JSON: {e}"))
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
