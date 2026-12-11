//! Mac Universal Control-style Continuity Engine for Windows:
//! 1. **Bluetooth Low Energy (`BLE`) Proximity Radar** (`Windows.Devices.Bluetooth.Advertisement`):
//!    Broadcasts & scans 23-byte `"WGL1"` BLE manufacturer beacons carrying the laptop's IPv4,
//!    port, short machine hash, pairing flag, and RSSI signal strength (`dBm`) — discovering
//!    nearby laptops effortlessly even when Guest/Corporate Wi-Fi AP Isolation blocks UDP broadcast!
//! 2. **Concurrent `Wi-Fi Direct` Virtual P2P Radio** (`Windows.Devices.WiFiDirect`):
//!    Starts a Windows `Microsoft Wi-Fi Direct Virtual Adapter` Autonomous Group Owner (`5 GHz` P2P)
//!    concurrently alongside regular internet Wi-Fi (never dropping internet!) + enumerates all
//!    Wi-Fi Direct, USB4/Thunderbolt, Direct Ethernet, and LAN IPv4 interfaces.
//! 3. **Zero-Jitter `AC_VO` Encrypted Direct UDP Fast-Lane**:
//!    Marks sockets with `DSCP EF` (`0xB8` -> 802.11e Hardware Voice Queue `AC_VO`), probes all
//!    candidate radio paths every 1.5 s, automatically locks onto the lowest-microsecond path
//!    (`Wi-Fi Direct P2P` / `Direct Wired` / `Direct UDP`), and streams `MouseMove` + `24 kHz`
//!    `AudioFrame` datagrams over `ChaCha20-Poly1305` with a 64-packet sliding anti-replay window.

use crate::config::TransportPreference;
use crate::crypto;
use crate::protocol::{WireMsg, decode_wire_payload, encode_wire_payload};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const BLE_COMPANY_ID: u16 = 0xFFFF;
pub const BLE_MAGIC: &[u8; 4] = b"WGL1";
pub const UDP_FAST_MAGIC: &[u8; 4] = b"WGU1";
const UDP_FAST_AAD: &[u8] = b"winglide-udp-fast-v1";

const TAG_PROBE: u8 = 0xD1;
const TAG_PONG: u8 = 0xD2;
const TAG_WIRE: u8 = 0xD3;

/// Transport paths in strict user-preferred priority order:
/// **USB-C (Thunderbolt / USB4 / bridge cable) > Ethernet LAN > Wi-Fi Direct > Wi-Fi > (BLE = discovery only)**.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DirectPathKind {
    #[default]
    TcpLan,
    UdpLanVo,
    DirectWired,
    WifiDirectP2p,
    UsbCable,
}

impl DirectPathKind {
    pub fn from_tag(s: &str) -> Self {
        match s {
            "usbc" => Self::UsbCable,
            "wfd" => Self::WifiDirectP2p,
            "wired" => Self::DirectWired,
            "tcp" => Self::TcpLan,
            _ => Self::UdpLanVo,
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            Self::UsbCable => "usbc",
            Self::DirectWired => "wired",
            Self::WifiDirectP2p => "wfd",
            Self::UdpLanVo => "udp_lan",
            Self::TcpLan => "tcp",
        }
    }

    pub fn badge_label(self) -> &'static str {
        match self {
            Self::UsbCable => "USB-C · Thunderbolt/USB4",
            Self::DirectWired => "Ethernet LAN",
            Self::WifiDirectP2p => "Wi-Fi Direct P2P",
            Self::UdpLanVo => "Wi-Fi LAN · AC_VO",
            Self::TcpLan => "LAN TCP",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::UsbCable => "USB-C",
            Self::DirectWired => "Ethernet",
            Self::WifiDirectP2p => "Wi-Fi Direct",
            Self::UdpLanVo => "Wi-Fi",
            Self::TcpLan => "TCP",
        }
    }

    pub fn icon_name(self) -> &'static str {
        match self {
            Self::UsbCable => "usb",
            Self::DirectWired => "ethernet-port",
            Self::WifiDirectP2p => "radio-tower",
            Self::UdpLanVo | Self::TcpLan => "wifi",
        }
    }

    /// Lower = preferred. `Type-C (0) > LAN (1) > Wi-Fi Direct (2) > Wi-Fi (3) > TCP fallback (4)`.
    pub fn priority_rank(self) -> u8 {
        match self {
            Self::UsbCable => 0,
            Self::DirectWired => 1,
            Self::WifiDirectP2p => 2,
            Self::UdpLanVo => 3,
            Self::TcpLan => 4,
        }
    }

    /// Rank honoring a user-selected preference while still falling back in strict priority order.
    pub fn effective_rank(self, pref: TransportPreference) -> u8 {
        let boosted = matches!(
            (pref, self),
            (TransportPreference::UsbC, Self::UsbCable)
                | (TransportPreference::Ethernet, Self::DirectWired)
                | (TransportPreference::WifiDirect, Self::WifiDirectP2p)
                | (TransportPreference::Wifi, Self::UdpLanVo)
        );
        if boosted { 0 } else { 1 + self.priority_rank() }
    }

    pub fn is_cable(self) -> bool {
        matches!(self, Self::UsbCable | Self::DirectWired)
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::TcpLan => 0,
            Self::UdpLanVo => 1,
            Self::DirectWired => 2,
            Self::WifiDirectP2p => 3,
            Self::UsbCable => 4,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            4 => Self::UsbCable,
            3 => Self::WifiDirectP2p,
            2 => Self::DirectWired,
            _ => Self::UdpLanVo,
        }
    }
}

#[derive(Clone, Debug)]
pub struct BleNearbySighting {
    pub short_id: [u8; 4],
    pub host_ipv4: String,
    pub port: u16,
    pub pairing_active: bool,
    pub wfd_active: bool,
    pub rssi_dbm: i16,
    pub short_name: String,
}

impl BleNearbySighting {
    pub fn proximity_label(rssi: i16) -> &'static str {
        if rssi >= -55 {
            "Desk Range"
        } else if rssi >= -72 {
            "Same Room"
        } else {
            "Nearby BLE"
        }
    }
}

pub fn machine_short_id(machine_id: &str) -> [u8; 4] {
    use sha2::Digest;
    let digest = Sha256::digest(machine_id.as_bytes());
    [digest[0], digest[1], digest[2], digest[3]]
}

pub fn encode_ble_beacon(
    machine_id: &str,
    machine_name: &str,
    ipv4: Ipv4Addr,
    port: u16,
    pairing_active: bool,
    wfd_active: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(23);
    out.extend_from_slice(BLE_MAGIC);
    out.extend_from_slice(&machine_short_id(machine_id));
    out.extend_from_slice(&ipv4.octets());
    out.extend_from_slice(&port.to_le_bytes());
    let flags = (u8::from(pairing_active)) | (u8::from(wfd_active) << 1);
    out.push(flags);
    let clean_name: String = machine_name
        .chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .take(8)
        .collect();
    let nb = clean_name.as_bytes();
    out.push(nb.len() as u8);
    out.extend_from_slice(nb);
    out
}

pub fn decode_ble_beacon(data: &[u8], rssi_dbm: i16) -> Option<BleNearbySighting> {
    if data.len() < 16 || &data[0..4] != BLE_MAGIC {
        return None;
    }
    let short_id: [u8; 4] = data[4..8].try_into().ok()?;
    let ipv4 = Ipv4Addr::new(data[8], data[9], data[10], data[11]);
    let port = u16::from_le_bytes([data[12], data[13]]);
    let flags = data[14];
    let nlen = (data[15] as usize).min(data.len().saturating_sub(16));
    let short_name = String::from_utf8_lossy(&data[16..16 + nlen])
        .trim()
        .to_string();
    Some(BleNearbySighting {
        short_id,
        host_ipv4: if ipv4.is_unspecified() {
            String::new()
        } else {
            ipv4.to_string()
        },
        port,
        pairing_active: (flags & 1) != 0,
        wfd_active: (flags & 2) != 0,
        rssi_dbm,
        short_name: if short_name.is_empty() {
            "Windows-Laptop".into()
        } else {
            short_name
        },
    })
}

// =========================================================================
// 64-Packet Sliding Anti-Replay Window + ChaCha20-Poly1305 UDP Fast Cipher
// =========================================================================

#[derive(Clone, Debug, Default)]
pub struct ReplayWindow {
    highest: u64,
    bitmap: u64,
    initialized: bool,
}

impl ReplayWindow {
    pub fn accept(&mut self, seq: u64) -> bool {
        if !self.initialized {
            self.initialized = true;
            self.highest = seq;
            self.bitmap = 1;
            return true;
        }
        if seq > self.highest {
            let shift = seq - self.highest;
            if shift >= 64 {
                self.bitmap = 1;
            } else {
                self.bitmap = (self.bitmap << shift) | 1;
            }
            self.highest = seq;
            true
        } else {
            let diff = self.highest - seq;
            if diff >= 64 {
                return false;
            }
            let mask = 1u64 << diff;
            if (self.bitmap & mask) != 0 {
                return false;
            }
            self.bitmap |= mask;
            true
        }
    }
}

pub struct UdpPeerSession {
    pub key_id: [u8; 16],
    cipher: ChaCha20Poly1305,
    tx_prefix: [u8; 4],
    expected_peer_short: [u8; 4],
    tx_seq: u64,
    rx_window: ReplayWindow,
    /// `(SocketAddr, DirectPathKind, best_rtt_us, last_pong_at)`
    pub candidates: Vec<(SocketAddr, DirectPathKind, Option<u64>, Option<Instant>)>,
    pub active_fast_path: Option<(SocketAddr, DirectPathKind, u64)>,
    pub pref: TransportPreference,
}

impl UdpPeerSession {
    pub fn from_token(token_b64: &str, my_id: &str, peer_id: &str) -> Option<Self> {
        let raw_tok = crypto::b64_decode_exact::<32>(token_b64)?;
        let key_id = crypto::key_id_from_token(token_b64);
        let hk = Hkdf::<Sha256>::new(Some(&key_id), &raw_tok);
        let mut okm = [0u8; 32];
        hk.expand(b"winglide-udp-fastlane-key-v1", &mut okm).ok()?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&okm));
        let sh = machine_short_id(my_id);
        let peer_sh = machine_short_id(peer_id);
        let epoch_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(1);
        Some(Self {
            key_id,
            cipher,
            tx_prefix: sh,
            expected_peer_short: peer_sh,
            tx_seq: (epoch_secs << 24) | 1,
            rx_window: ReplayWindow::default(),
            candidates: Vec::new(),
            active_fast_path: None,
            pref: TransportPreference::Auto,
        })
    }

    pub fn reset_rx_window(&mut self) {
        self.rx_window = ReplayWindow::default();
    }

    pub fn set_preference(&mut self, pref: TransportPreference) {
        if self.pref != pref {
            self.pref = pref;
            self.recompute_best_path();
        }
    }

    pub fn update_candidates(
        &mut self,
        udp_port: u16,
        list: &[(String, String)],
        fallback_host: &str,
        local_own_ips: &[String],
        local_fast_port: u16,
    ) {
        if udp_port == 0 {
            return;
        }
        // Prune any previously stored self-collision IPs (e.g. shared 192.168.137.1 WFD GO IPs!)
        self.candidates.retain(|(sa, _, _, _)| {
            !(sa.port() == local_fast_port
                && local_own_ips.iter().any(|own| own == &sa.ip().to_string()))
        });
        let mut upsert = |ip_str: &str, kind: DirectPathKind, authoritative: bool| {
            if udp_port == local_fast_port && local_own_ips.iter().any(|own| own == ip_str) {
                return;
            }
            if let Ok(ip) = ip_str.parse::<Ipv4Addr>()
                && !ip.is_unspecified()
            {
                let sa = SocketAddr::from((ip, udp_port));
                if let Some(existing) = self.candidates.iter_mut().find(|(e, _, _, _)| *e == sa) {
                    // Authoritative DirectLinkOffer tags MUST upgrade stale fallback tags
                    // (e.g. an Ethernet IP initially added as `UdpLanVo` -> `DirectWired`).
                    if authoritative {
                        existing.1 = kind;
                    }
                } else {
                    self.candidates.push((sa, kind, None, None));
                }
            }
        };
        for (ip, tag) in list {
            upsert(ip, DirectPathKind::from_tag(tag), true);
        }
        if !fallback_host.is_empty() {
            upsert(fallback_host, DirectPathKind::UdpLanVo, false);
        }
        self.recompute_best_path();
    }

    pub fn seal_datagram(&mut self, inner: &[u8], out: &mut Vec<u8>) -> bool {
        let seq = self.tx_seq;
        self.tx_seq = self.tx_seq.wrapping_add(1);
        let mut nonce = [0u8; 12];
        nonce[0..4].copy_from_slice(&self.tx_prefix);
        nonce[4..12].copy_from_slice(&seq.to_le_bytes());
        let Ok(ct) = self.cipher.encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: inner,
                aad: UDP_FAST_AAD,
            },
        ) else {
            return false;
        };
        out.clear();
        out.reserve(32 + ct.len());
        out.extend_from_slice(UDP_FAST_MAGIC);
        out.extend_from_slice(&self.key_id);
        out.extend_from_slice(&self.tx_prefix);
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&ct);
        true
    }

    pub fn open_datagram(&mut self, packet: &[u8], sender_short: [u8; 4]) -> Option<Vec<u8>> {
        if packet.len() < 48 || &packet[0..4] != UDP_FAST_MAGIC {
            return None;
        }
        // HARD SELF-LOOPBACK REJECTION: never accept a packet carrying our own machine hash or
        // any sender hash other than the paired remote peer (prevents 192.168.137.1 WFD GO self-loop!).
        if sender_short == self.tx_prefix || sender_short != self.expected_peer_short {
            return None;
        }
        let seq = u64::from_le_bytes(packet[24..32].try_into().ok()?);
        let mut nonce = [0u8; 12];
        nonce[0..4].copy_from_slice(&sender_short);
        nonce[4..12].copy_from_slice(&seq.to_le_bytes());
        let plain = self
            .cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &packet[32..],
                    aad: UDP_FAST_AAD,
                },
            )
            .ok()?;
        if !self.rx_window.accept(seq) {
            return None;
        }
        Some(plain)
    }

    pub fn record_pong(&mut self, from: SocketAddr, kind: DirectPathKind, rtt_us: u64) {
        // Reject bogus wake-from-sleep / queued-buffer RTT outliers (> 1.5 s) so a laptop sleep
        // cycle can never poison LAN latency with 56,000 ms spikes or trigger Ethernet <-> Wi-Fi flapping.
        if rtt_us > 1_500_000 {
            return;
        }
        let now = Instant::now();
        if let Some(entry) = self.candidates.iter_mut().find(|(sa, _, _, _)| *sa == from) {
            // Preserve the authoritative candidate kind from `DirectLinkOffer` so an in-flight
            // pong carrying an older echoed tag never downgrades Ethernet/USB-C back to Wi-Fi.
            if entry.1 == DirectPathKind::TcpLan {
                entry.1 = kind;
            }
            let smoothed = match (entry.2, entry.3) {
                (Some(prev), Some(at)) if at.elapsed().as_millis() <= 4000 => {
                    if rtt_us <= prev {
                        (prev + rtt_us) / 2
                    } else {
                        (prev.saturating_mul(3).saturating_add(rtt_us)) / 4
                    }
                }
                _ => rtt_us,
            };
            entry.2 = Some(smoothed);
            entry.3 = Some(now);
        } else {
            self.candidates.push((from, kind, Some(rtt_us), Some(now)));
        }
        self.recompute_best_path();
    }

    pub fn recompute_best_path(&mut self) {
        // Expire stale paths (> 2.8 s without pong), then pick by effective priority:
        // USB-C (Thunderbolt/USB4/bridge) > Ethernet LAN > Wi-Fi Direct > Wi-Fi (or preferred tier first).
        let pref = self.pref;
        let best = self
            .candidates
            .iter()
            .filter_map(|&(sa, kind, rtt_opt, at_opt)| {
                let rtt = rtt_opt?;
                let at = at_opt?;
                if at.elapsed().as_millis() > 2800 {
                    return None;
                }
                Some(((kind.effective_rank(pref), rtt), sa, kind, rtt))
            })
            .min_by_key(|x| x.0);

        self.active_fast_path = best.map(|(_, sa, kind, rtt)| (sa, kind, rtt));
    }

    /// Fresh (pong within 2.8 s) candidate paths sorted by priority, for UI & diagnostics.
    pub fn live_paths(&self) -> Vec<(SocketAddr, DirectPathKind, u64)> {
        let pref = self.pref;
        let mut v: Vec<(SocketAddr, DirectPathKind, u64)> = self
            .candidates
            .iter()
            .filter_map(|&(sa, kind, rtt_opt, at_opt)| {
                let rtt = rtt_opt?;
                (at_opt?.elapsed().as_millis() <= 2800).then_some((sa, kind, rtt))
            })
            .collect();
        v.sort_by_key(|(_, k, rtt)| (k.effective_rank(pref), *rtt));
        v
    }

    /// Is there a live (recently ponged) cable path of `kind` to the peer's `ip`?
    pub fn has_live_path_to(&self, ip: &str) -> bool {
        self.candidates.iter().any(|&(sa, _, rtt, at)| {
            rtt.is_some()
                && at.is_some_and(|t| t.elapsed().as_millis() <= 2800)
                && sa.ip().to_string() == ip
        })
    }

    pub fn live_fast_target(&mut self) -> Option<(SocketAddr, DirectPathKind, u64)> {
        self.recompute_best_path();
        self.active_fast_path
    }
}

pub enum DecodedFastPacket {
    Probe { sent_us: u64, kind: DirectPathKind },
    Pong { sent_us: u64, kind: DirectPathKind },
    Wire(WireMsg),
}

pub fn encode_fast_probe(sent_us: u64, kind: DirectPathKind) -> [u8; 10] {
    let mut b = [0u8; 10];
    b[0] = TAG_PROBE;
    b[1] = kind.to_u8();
    b[2..10].copy_from_slice(&sent_us.to_le_bytes());
    b
}

pub fn encode_fast_pong(sent_us: u64, kind: DirectPathKind) -> [u8; 10] {
    let mut b = [0u8; 10];
    b[0] = TAG_PONG;
    b[1] = kind.to_u8();
    b[2..10].copy_from_slice(&sent_us.to_le_bytes());
    b
}

pub fn encode_fast_wire(msg: &WireMsg, scratch: &mut Vec<u8>, out: &mut Vec<u8>) -> bool {
    if encode_wire_payload(msg, scratch).is_err() {
        return false;
    }
    out.clear();
    out.reserve(1 + scratch.len());
    out.push(TAG_WIRE);
    out.extend_from_slice(scratch);
    true
}

pub fn decode_fast_inner(plain: &[u8]) -> Option<DecodedFastPacket> {
    let &tag = plain.first()?;
    match tag {
        TAG_PROBE if plain.len() == 10 => Some(DecodedFastPacket::Probe {
            kind: DirectPathKind::from_u8(plain[1]),
            sent_us: u64::from_le_bytes(plain[2..10].try_into().ok()?),
        }),
        TAG_PONG if plain.len() == 10 => Some(DecodedFastPacket::Pong {
            kind: DirectPathKind::from_u8(plain[1]),
            sent_us: u64::from_le_bytes(plain[2..10].try_into().ok()?),
        }),
        TAG_WIRE if plain.len() > 1 => decode_wire_payload(&plain[1..])
            .ok()
            .map(DecodedFastPacket::Wire),
        _ => None,
    }
}

// =========================================================================
// WinSock QoS (`DSCP EF` -> Wi-Fi `AC_VO` Hardware Voice Queue) & Multi-NIC
// =========================================================================

#[cfg(windows)]
pub fn configure_realtime_udp_socket(sock: &UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{IP_TOS, IPPROTO_IP, WSAIoctl, setsockopt};
    unsafe {
        let raw = sock.as_raw_socket() as usize;
        // DSCP 46 (Expedited Forwarding = 0xB8) maps to 802.11e WMM AC_VO (Hardware Voice Queue)!
        let tos: i32 = 0xB8;
        let _ = setsockopt(
            raw,
            IPPROTO_IP,
            IP_TOS,
            &tos as *const i32 as *const u8,
            std::mem::size_of::<i32>() as i32,
        );
        // Disable SIO_UDP_CONNRESET (0x9800000C) so unreachable probe IPs never error the socket!
        const SIO_UDP_CONNRESET: u32 = 0x9800_000C;
        let mut disable: u32 = 0;
        let mut bytes_ret: u32 = 0;
        let _ = WSAIoctl(
            raw,
            SIO_UDP_CONNRESET,
            &mut disable as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_ret,
            std::ptr::null_mut(),
            None,
        );
    }
}

#[cfg(not(windows))]
pub fn configure_realtime_udp_socket(_sock: &UdpSocket) {}

/// A classified local IPv4 interface (`tag`: `"usbc"` | `"wired"` | `"udp_lan"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalIface {
    pub ip: String,
    pub prefix: u8,
    pub tag: &'static str,
    pub name: String,
    pub desc: String,
    pub speed_mbps: u64,
}

impl LocalIface {
    pub fn kind(&self) -> DirectPathKind {
        DirectPathKind::from_tag(self.tag)
    }

    pub fn is_link_local(&self) -> bool {
        self.ip.starts_with("169.254.")
    }

    /// Subnet-directed broadcast (e.g. `169.254.255.255` on a USB4 / direct-Ethernet link-local cable).
    pub fn broadcast(&self) -> Option<Ipv4Addr> {
        if self.prefix == 0 || self.prefix > 30 {
            return None;
        }
        let ip: Ipv4Addr = self.ip.parse().ok()?;
        let mask: u32 = u32::MAX << (32 - self.prefix as u32);
        Some(Ipv4Addr::from(u32::from(ip) | !mask))
    }
}

/// Classify a network adapter from its Windows description/friendly name and `IfType`.
/// Returns `None` for virtual / VPN / Bluetooth / Wi-Fi-Direct-virtual adapters that must be skipped.
pub fn classify_adapter(desc_and_name: &str, if_type: u32) -> Option<&'static str> {
    let c = desc_and_name.to_ascii_lowercase();
    const SKIP: [&str; 12] = [
        "vethernet",
        "wsl",
        "hyper-v",
        "virtualbox",
        "vmware",
        "vpn",
        "mcafee",
        "bluetooth",
        "loopback",
        "tap-windows",
        "wireguard",
        "pseudo-interface",
    ];
    if SKIP.iter().any(|s| c.contains(s)) {
        return None;
    }
    // Wi-Fi Direct virtual radios are injected separately via `wfd_extra` once associated.
    if c.contains("wi-fi direct")
        || c.contains("vwifi")
        || c.contains("hosted network")
        || c.contains("local area connection*")
    {
        return None;
    }
    // USB-C host-to-host links: USB4 P2P networking, Thunderbolt Networking, USB bridge/transfer cables.
    const USBC: [&str; 11] = [
        "usb4",
        "thunderbolt",
        "p2p network adapter",
        "remote ndis",
        "rndis",
        "usb ncm",
        "host-to-host",
        "host to host",
        "usb bridge",
        "easy transfer",
        "data link",
    ];
    if USBC.iter().any(|s| c.contains(s)) {
        return Some("usbc");
    }
    match if_type {
        6 => Some("wired"),  // IF_TYPE_ETHERNET_CSMACD (incl. USB Ethernet dongles & docks)
        71 => Some("udp_lan"), // IF_TYPE_IEEE80211 (Wi-Fi)
        _ => Some("udp_lan"),
    }
}

/// Enumerate all active, non-virtual local IPv4 interfaces sorted by path priority
/// (USB-C > Ethernet > Wi-Fi).
#[cfg(windows)]
pub fn enumerate_local_ifaces() -> Vec<LocalIface> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    let mut out: Vec<LocalIface> = Vec::new();
    unsafe {
        let mut buf_len: u32 = 64 * 1024;
        let mut buf = vec![0u8; buf_len as usize];
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut ret = GetAdaptersAddresses(
            AF_INET as u32,
            flags,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
            &mut buf_len,
        );
        if ret == 111 {
            // ERROR_BUFFER_OVERFLOW: retry with the size Windows asked for
            buf = vec![0u8; buf_len as usize + 1024];
            ret = GetAdaptersAddresses(
                AF_INET as u32,
                flags,
                std::ptr::null(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut buf_len,
            );
        }
        if ret != 0 {
            return out;
        }
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let ad = &*cur;
            if ad.OperStatus == IfOperStatusUp && ad.IfType != 24 {
                let desc = pwstr_to_string(ad.Description);
                let friendly = pwstr_to_string(ad.FriendlyName);
                if let Some(tag) = classify_adapter(&format!("{desc} {friendly}"), ad.IfType) {
                    let mut ua = ad.FirstUnicastAddress;
                    while !ua.is_null() {
                        let u = &*ua;
                        if !u.Address.lpSockaddr.is_null()
                            && (*u.Address.lpSockaddr).sa_family == AF_INET
                        {
                            let sin = &*(u.Address.lpSockaddr as *const SOCKADDR_IN);
                            let o = sin.sin_addr.S_un.S_addr.to_ne_bytes();
                            let ip = Ipv4Addr::new(o[0], o[1], o[2], o[3]);
                            let ip_s = ip.to_string();
                            if !ip.is_loopback()
                                && !ip.is_unspecified()
                                && !ip_s.starts_with("192.168.56.")
                                && !out.iter().any(|x| x.ip == ip_s)
                            {
                                // Windows Mobile Hotspot / Wi-Fi Direct group owner subnet: a
                                // direct laptop-to-laptop radio link, not the shared router LAN.
                                let tag = if tag == "udp_lan" && ip_s.starts_with("192.168.137.") {
                                    "wfd"
                                } else {
                                    tag
                                };
                                // u64::MAX means "unknown" (virtual / hosted adapters).
                                let speed_mbps = if ad.TransmitLinkSpeed == u64::MAX {
                                    0
                                } else {
                                    ad.TransmitLinkSpeed / 1_000_000
                                };
                                out.push(LocalIface {
                                    ip: ip_s,
                                    prefix: u.OnLinkPrefixLength,
                                    tag,
                                    name: friendly.clone(),
                                    desc: desc.clone(),
                                    speed_mbps,
                                });
                            }
                        }
                        ua = u.Next;
                    }
                }
            }
            cur = ad.Next;
        }
    }
    out.sort_by_key(|i| (i.kind().priority_rank(), i.is_link_local()));
    out
}

#[cfg(not(windows))]
pub fn enumerate_local_ifaces() -> Vec<LocalIface> {
    Vec::new()
}

/// All UDP discovery broadcast targets: limited broadcast + every interface's directed broadcast
/// (so beacons also travel over USB4/Thunderbolt and direct-Ethernet link-local cables).
pub fn broadcast_targets(ifaces: &[LocalIface]) -> Vec<Ipv4Addr> {
    let mut v = vec![Ipv4Addr::BROADCAST];
    for i in ifaces {
        if let Some(b) = i.broadcast()
            && !v.contains(&b)
        {
            v.push(b);
        }
    }
    v
}

/// Enumerate all active local IPv4 candidates as `(ip, "usbc" | "wired" | "wfd" | "udp_lan")`,
/// ordered by priority: USB-C > Ethernet LAN > Wi-Fi Direct > Wi-Fi.
pub fn enumerate_local_candidate_ips(wfd_extra: &[String]) -> Vec<(String, String)> {
    let mut results: Vec<(String, String)> = enumerate_local_ifaces()
        .into_iter()
        .map(|i| (i.ip, i.tag.to_string()))
        .collect();
    for ip in wfd_extra {
        if !ip.is_empty() && !results.iter().any(|(x, _)| x == ip) {
            results.push((ip.clone(), "wfd".into()));
        }
    }
    results.sort_by_key(|(_, tag)| DirectPathKind::from_tag(tag).priority_rank());
    results
}

#[cfg(windows)]
unsafe fn pwstr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0usize;
        while len < 256 && *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

// =========================================================================
// WinRT Bluetooth LE Publisher + Watcher & Wi-Fi Direct Virtual P2P Radio
// =========================================================================

pub struct ContinuityRadios {
    pub ble_active: bool,
    pub wfd_active: bool,
    pub wfd_ssid: String,
    pub wfd_endpoints: Arc<Mutex<Vec<String>>>,
    pub wfd_remote_endpoints: Arc<Mutex<Vec<(String, String)>>>,
    pub wfd_status: Arc<Mutex<String>>,
    allowed_peers: Arc<Mutex<Vec<String>>>,
    wfd_scanning: Arc<AtomicBool>,
    #[cfg(windows)]
    _ble_pub: Option<windows::Devices::Bluetooth::Advertisement::BluetoothLEAdvertisementPublisher>,
    #[cfg(windows)]
    _ble_watch: Option<windows::Devices::Bluetooth::Advertisement::BluetoothLEAdvertisementWatcher>,
    #[cfg(windows)]
    _wfd_pub: Option<windows::Devices::WiFiDirect::WiFiDirectAdvertisementPublisher>,
    #[cfg(windows)]
    _wfd_listener: Option<windows::Devices::WiFiDirect::WiFiDirectConnectionListener>,
    #[cfg(windows)]
    _wfd_peers: Arc<Mutex<Vec<windows::Devices::WiFiDirect::WiFiDirectDevice>>>,
}

impl ContinuityRadios {
    pub fn start_disabled() -> Self {
        Self {
            ble_active: false,
            wfd_active: false,
            wfd_ssid: String::new(),
            wfd_endpoints: Arc::new(Mutex::new(Vec::new())),
            wfd_remote_endpoints: Arc::new(Mutex::new(Vec::new())),
            wfd_status: Arc::new(Mutex::new("Off".into())),
            allowed_peers: Arc::new(Mutex::new(Vec::new())),
            wfd_scanning: Arc::new(AtomicBool::new(false)),
            #[cfg(windows)]
            _ble_pub: None,
            #[cfg(windows)]
            _ble_watch: None,
            #[cfg(windows)]
            _wfd_pub: None,
            #[cfg(windows)]
            _wfd_listener: None,
            #[cfg(windows)]
            _wfd_peers: Arc::new(Mutex::new(Vec::new())),
        }
    }

    #[cfg(windows)]
    pub fn start_live<F>(
        enable_ble: bool,
        enable_wfd: bool,
        machine_id: &str,
        machine_name: &str,
        lan_ip: &str,
        listen_port: u16,
        pairing_active: bool,
        allowed_peer_names: Vec<String>,
        on_ble_sighting: F,
    ) -> Self
    where
        F: Fn(BleNearbySighting) + Send + Sync + 'static,
    {
        let mut out = Self::start_disabled();
        if let Ok(mut g) = out.allowed_peers.lock() {
            *g = allowed_peer_names;
        }
        let my_short = machine_short_id(machine_id);
        let ipv4 = lan_ip
            .parse::<Ipv4Addr>()
            .unwrap_or(Ipv4Addr::UNSPECIFIED);

        // 1. Start Concurrent Wi-Fi Direct P2P Publisher & Listener (stays connected to home Wi-Fi!)
        if enable_wfd {
            match start_wifi_direct_go(
                machine_id,
                Arc::clone(&out.allowed_peers),
                Arc::clone(&out.wfd_endpoints),
                Arc::clone(&out.wfd_remote_endpoints),
                Arc::clone(&out.wfd_status),
            ) {
                Ok((pub_h, list_h, ssid, peers_hold)) => {
                    out.wfd_active = true;
                    out.wfd_ssid = ssid;
                    out._wfd_pub = Some(pub_h);
                    out._wfd_listener = Some(list_h);
                    out._wfd_peers = peers_hold;
                }
                Err(e) => {
                    if let Ok(mut s) = out.wfd_status.lock() {
                        *s = format!("Unavailable ({e})");
                    }
                }
            }
        }

        // 2. Start Bluetooth Low Energy (`BLE`) Proximity Publisher & Active Scanner
        if enable_ble {
            let payload = encode_ble_beacon(
                machine_id,
                machine_name,
                ipv4,
                listen_port,
                pairing_active,
                out.wfd_active,
            );
            if let Ok(p) = start_ble_publisher(&payload) {
                out.ble_active = true;
                out._ble_pub = Some(p);
            }
            if let Ok(w) = start_ble_watcher(my_short, on_ble_sighting) {
                out.ble_active = true;
                out._ble_watch = Some(w);
            }
        }

        out
    }

    #[cfg(not(windows))]
    pub fn start_live<F>(
        _enable_ble: bool,
        _enable_wfd: bool,
        _machine_id: &str,
        _machine_name: &str,
        _lan_ip: &str,
        _listen_port: u16,
        _pairing_active: bool,
        _allowed_peer_names: Vec<String>,
        _on_ble_sighting: F,
    ) -> Self
    where
        F: Fn(BleNearbySighting) + Send + Sync + 'static,
    {
        Self::start_disabled()
    }

    pub fn set_allowed_peers(&self, names: Vec<String>) {
        if let Ok(mut g) = self.allowed_peers.lock() {
            *g = names;
        }
    }

    pub fn wfd_extra_ips(&self) -> Vec<String> {
        self.wfd_endpoints
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    pub fn wfd_remote_ips(&self) -> Vec<(String, String)> {
        self.wfd_remote_endpoints
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    pub fn wfd_status_text(&self) -> String {
        self.wfd_status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    #[cfg(windows)]
    pub fn try_associate_peer_wfd(&self, peer_name: &str) {
        let target = peer_name.trim().to_string();
        if !self.wfd_active || target.is_empty() {
            return;
        }
        // Already have a live WFD remote IP for this peer? Skip re-scanning.
        if let Ok(rem) = self.wfd_remote_endpoints.lock()
            && rem.iter().any(|(n, _)| wfd_names_match(n, &target))
        {
            return;
        }
        if self.wfd_scanning.swap(true, Ordering::AcqRel) {
            return;
        }
        let eps = Arc::clone(&self.wfd_endpoints);
        let rem = Arc::clone(&self.wfd_remote_endpoints);
        let hold = Arc::clone(&self._wfd_peers);
        let status = Arc::clone(&self.wfd_status);
        let scanning = Arc::clone(&self.wfd_scanning);
        std::thread::spawn(move || {
            use windows::Devices::Enumeration::DeviceInformation;
            use windows::Devices::WiFiDirect::{WiFiDirectDevice, WiFiDirectDeviceSelectorType};

            struct ResetFlag(Arc<AtomicBool>);
            impl Drop for ResetFlag {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _guard = ResetFlag(scanning);

            set_wfd_status(&status, format!("Scanning Wi-Fi Direct for {target}…"));

            // Check already-paired P2P devices first (fast), then AssociationEndpoint (discovers unpaired peers).
            let selectors = [
                WiFiDirectDevice::GetDeviceSelector().ok(),
                WiFiDirectDevice::GetDeviceSelector2(
                    WiFiDirectDeviceSelectorType::AssociationEndpoint,
                )
                .ok(),
            ];

            let mut found = false;
            'outer: for sel in selectors.into_iter().flatten() {
                let Ok(find_op) = DeviceInformation::FindAllAsyncAqsFilter(&sel) else {
                    continue;
                };
                let Ok(list) = find_op.get() else {
                    continue;
                };
                let count = list.Size().unwrap_or(0);
                for i in 0..count {
                    let Ok(info) = list.GetAt(i) else {
                        continue;
                    };
                    let Ok(nm) = info.Name() else {
                        continue;
                    };
                    let name_s = nm.to_string();
                    if !wfd_names_match(&name_s, &target) {
                        continue;
                    }
                    found = true;
                    if let Ok(id) = info.Id()
                        && connect_wfd_device(
                            &info,
                            &id,
                            &target,
                            0, // client intent; listener uses 15 so GO negotiation never deadlocks
                            &eps,
                            &rem,
                            &hold,
                            &status,
                        )
                    {
                        break 'outer;
                    }
                }
            }
            if !found {
                set_wfd_status(
                    &status,
                    format!("Listening · {target} not seen on Wi-Fi Direct yet"),
                );
            }
        });
    }

    #[cfg(not(windows))]
    pub fn try_associate_peer_wfd(&self, _peer_name: &str) {}
}

impl Drop for ContinuityRadios {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            if let Some(w) = &self._ble_watch {
                let _ = w.Stop();
            }
            if let Some(p) = &self._ble_pub {
                let _ = p.Stop();
            }
            if let Some(wp) = &self._wfd_pub {
                let _ = wp.Stop();
            }
        }
    }
}

#[cfg(windows)]
fn start_ble_publisher(
    payload: &[u8],
) -> windows::core::Result<windows::Devices::Bluetooth::Advertisement::BluetoothLEAdvertisementPublisher>
{
    use windows::Devices::Bluetooth::Advertisement::{
        BluetoothLEAdvertisement, BluetoothLEAdvertisementPublisher, BluetoothLEManufacturerData,
    };
    use windows::Storage::Streams::DataWriter;

    let writer = DataWriter::new()?;
    writer.WriteBytes(payload)?;
    let buf = writer.DetachBuffer()?;
    let mfg = BluetoothLEManufacturerData::Create(BLE_COMPANY_ID, &buf)?;
    let adv = BluetoothLEAdvertisement::new()?;
    adv.ManufacturerData()?.Append(&mfg)?;
    let publisher = BluetoothLEAdvertisementPublisher::Create(&adv)?;
    publisher.Start()?;
    Ok(publisher)
}

#[cfg(windows)]
fn start_ble_watcher<F>(
    my_short: [u8; 4],
    on_sighting: F,
) -> windows::core::Result<windows::Devices::Bluetooth::Advertisement::BluetoothLEAdvertisementWatcher>
where
    F: Fn(BleNearbySighting) + Send + Sync + 'static,
{
    use windows::Devices::Bluetooth::Advertisement::{
        BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
        BluetoothLEScanningMode,
    };
    use windows::Foundation::TypedEventHandler;
    use windows::Storage::Streams::DataReader;

    let watcher = BluetoothLEAdvertisementWatcher::new()?;
    let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Active);
    let cb = Arc::new(on_sighting);

    watcher.Received(&TypedEventHandler::<
        BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementReceivedEventArgs,
    >::new(move |_, args| {
        if let Some(args) = args.as_ref()
            && let Ok(rssi) = args.RawSignalStrengthInDBm()
            && let Ok(adv) = args.Advertisement()
            && let Ok(list) = adv.GetManufacturerDataByCompanyId(BLE_COMPANY_ID)
        {
            let count = list.Size().unwrap_or(0);
            for i in 0..count {
                if let Ok(mfg) = list.GetAt(i)
                    && let Ok(buf) = mfg.Data()
                    && let Ok(reader) = DataReader::FromBuffer(&buf)
                    && let Ok(len) = reader.UnconsumedBufferLength()
                    && (16..=64).contains(&len)
                {
                    let mut raw = vec![0u8; len as usize];
                    if reader.ReadBytes(&mut raw).is_ok()
                        && let Some(sighting) = decode_ble_beacon(&raw, rssi)
                        && sighting.short_id != my_short
                    {
                        cb(sighting);
                    }
                }
            }
        }
        Ok(())
    }))?;

    watcher.Start()?;
    Ok(watcher)
}

#[cfg(windows)]
fn set_wfd_status(slot: &Arc<Mutex<String>>, msg: impl Into<String>) {
    if let Ok(mut g) = slot.lock() {
        *g = msg.into();
    }
}

#[cfg(windows)]
fn wfd_names_match(discovered: &str, peer_name: &str) -> bool {
    let a = discovered.trim().to_ascii_lowercase();
    let b = peer_name.trim().to_ascii_lowercase();
    if a.len() < 3 || b.len() < 3 {
        return false;
    }
    a == b || a.contains(&b) || b.contains(&a)
}

#[cfg(windows)]
fn is_plain_ipv4(s: &str) -> bool {
    s.parse::<Ipv4Addr>()
        .is_ok_and(|ip| !ip.is_loopback() && !ip.is_unspecified())
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn connect_wfd_device(
    dev_info: &windows::Devices::Enumeration::DeviceInformation,
    dev_id: &windows::core::HSTRING,
    peer_label: &str,
    go_intent: i16,
    eps: &Arc<Mutex<Vec<String>>>,
    rem: &Arc<Mutex<Vec<(String, String)>>>,
    hold: &Arc<Mutex<Vec<windows::Devices::WiFiDirect::WiFiDirectDevice>>>,
    status: &Arc<Mutex<String>>,
) -> bool {
    use windows::Devices::Enumeration::{
        DeviceInformationCustomPairing, DevicePairingKinds, DevicePairingProtectionLevel,
        DevicePairingRequestedEventArgs, DevicePairingResultStatus,
    };
    use windows::Devices::WiFiDirect::{
        WiFiDirectConfigurationMethod, WiFiDirectConnectionParameters, WiFiDirectDevice,
        WiFiDirectPairingProcedure,
    };
    use windows::Foundation::TypedEventHandler;

    let Ok(params) = WiFiDirectConnectionParameters::new() else {
        return false;
    };
    let _ = params.SetGroupOwnerIntent(go_intent);
    let _ = params.SetPreferredPairingProcedure(WiFiDirectPairingProcedure::GroupOwnerNegotiation);
    if let Ok(methods) = params.PreferenceOrderedConfigurationMethods() {
        let _ = methods.Append(WiFiDirectConfigurationMethod::PushButton);
    }

    if let Ok(pairing) = dev_info.Pairing()
        && !pairing.IsPaired().unwrap_or(false)
    {
        set_wfd_status(status, format!("Pairing Wi-Fi Direct with {peer_label}…"));
        if let Ok(custom) = pairing.Custom() {
            let token = custom.PairingRequested(&TypedEventHandler::<
                DeviceInformationCustomPairing,
                DevicePairingRequestedEventArgs,
            >::new(|_, args| {
                if let Some(a) = args.as_ref() {
                    let _ = a.Accept();
                }
                Ok(())
            }));
            let paired_ok = custom
                .PairWithProtectionLevelAndSettingsAsync(
                    DevicePairingKinds::ConfirmOnly,
                    DevicePairingProtectionLevel::Default,
                    &params,
                )
                .and_then(|op| op.get())
                .map(|r| {
                    let st = r.Status().unwrap_or(DevicePairingResultStatus::Failed);
                    let ok = st == DevicePairingResultStatus::Paired
                        || st == DevicePairingResultStatus::AlreadyPaired;
                    if !ok {
                        let friendly = match st {
                            DevicePairingResultStatus::NotReadyToPair => "Standby — peer not ready yet",
                            DevicePairingResultStatus::OperationAlreadyInProgress => "Pairing already in progress…",
                            DevicePairingResultStatus::RejectedByHandler => "Waiting for peer confirmation",
                            DevicePairingResultStatus::AccessDenied => "Standby — ready when needed",
                            DevicePairingResultStatus::AuthenticationTimeout => "Timed out — will retry automatically",
                            DevicePairingResultStatus::ConnectionRejected => "Standby — peer busy",
                            _ => "Standby — ready when needed",
                        };
                        set_wfd_status(status, format!("Wi-Fi Direct ({peer_label}): {friendly}"));
                    }
                    ok
                })
                .unwrap_or_else(|e| {
                    set_wfd_status(status, format!("Wi-Fi Direct pair error: {e}"));
                    false
                });
            if let Ok(tok) = token {
                let _ = custom.RemovePairingRequested(tok);
            }
            if !paired_ok {
                return false;
            }
        }
    }

    set_wfd_status(status, format!("Connecting Wi-Fi Direct to {peer_label}…"));
    let wfd_dev = match WiFiDirectDevice::FromIdAsync2(dev_id, &params).and_then(|op| op.get()) {
        Ok(d) => d,
        Err(e) => {
            set_wfd_status(status, format!("Wi-Fi Direct connect failed: {e}"));
            return false;
        }
    };

    let mut local_ip = String::new();
    let mut remote_ip = String::new();
    if let Ok(pairs) = wfd_dev.GetConnectionEndpointPairs() {
        let n = pairs.Size().unwrap_or(0);
        for i in 0..n {
            if let Ok(ep) = pairs.GetAt(i) {
                if let Ok(lh) = ep.LocalHostName()
                    && let Ok(raw) = lh.RawName()
                {
                    let s = raw.to_string();
                    if is_plain_ipv4(&s) {
                        local_ip = s.clone();
                        if let Ok(mut g) = eps.lock()
                            && !g.contains(&s)
                        {
                            g.push(s);
                        }
                    }
                }
                if let Ok(rh) = ep.RemoteHostName()
                    && let Ok(raw) = rh.RawName()
                {
                    let s = raw.to_string();
                    if is_plain_ipv4(&s) {
                        remote_ip = s.clone();
                        if let Ok(mut g) = rem.lock() {
                            g.retain(|(n, _)| !wfd_names_match(n, peer_label));
                            g.push((peer_label.to_string(), s));
                        }
                    }
                }
            }
        }
    }

    if let Ok(mut ph) = hold.lock() {
        ph.push(wfd_dev);
    }
    if !remote_ip.is_empty() {
        set_wfd_status(
            status,
            format!("Connected to {peer_label} ({local_ip} · peer {remote_ip})"),
        );
        true
    } else {
        set_wfd_status(
            status,
            format!("Associated with {peer_label} (waiting for IPv4)"),
        );
        false
    }
}

#[cfg(windows)]
#[allow(clippy::type_complexity)]
fn start_wifi_direct_go(
    machine_id: &str,
    allowed_peers: Arc<Mutex<Vec<String>>>,
    endpoints: Arc<Mutex<Vec<String>>>,
    remote_endpoints: Arc<Mutex<Vec<(String, String)>>>,
    status: Arc<Mutex<String>>,
) -> windows::core::Result<(
    windows::Devices::WiFiDirect::WiFiDirectAdvertisementPublisher,
    windows::Devices::WiFiDirect::WiFiDirectConnectionListener,
    String,
    Arc<Mutex<Vec<windows::Devices::WiFiDirect::WiFiDirectDevice>>>,
)> {
    use windows::Devices::WiFiDirect::{
        WiFiDirectAdvertisementListenStateDiscoverability, WiFiDirectAdvertisementPublisher,
        WiFiDirectConfigurationMethod, WiFiDirectConnectionListener,
        WiFiDirectConnectionRequestedEventArgs, WiFiDirectDevice,
    };
    use windows::Foundation::TypedEventHandler;

    let sh = machine_short_id(machine_id);
    let ssid = format!("DIRECT-WG-{:02X}{:02X}", sh[0], sh[1]);

    let publisher = WiFiDirectAdvertisementPublisher::new()?;
    let adv = publisher.Advertisement()?;
    adv.SetListenStateDiscoverability(WiFiDirectAdvertisementListenStateDiscoverability::Intensive)?;
    // Negotiated P2P (not forced Legacy Hotspot) so both laptops can pair & associate concurrently
    // while staying connected to their regular internet Wi-Fi.
    adv.SetIsAutonomousGroupOwnerEnabled(false)?;
    if let Ok(methods) = adv.SupportedConfigurationMethods() {
        let _ = methods.Append(WiFiDirectConfigurationMethod::PushButton);
    }

    let peers_hold: Arc<Mutex<Vec<WiFiDirectDevice>>> = Arc::new(Mutex::new(Vec::new()));
    let eps_cb = Arc::clone(&endpoints);
    let rem_cb = Arc::clone(&remote_endpoints);
    let peers_cb = Arc::clone(&peers_hold);
    let status_cb = Arc::clone(&status);
    let allowed_cb = Arc::clone(&allowed_peers);

    let listener = WiFiDirectConnectionListener::new()?;
    listener.ConnectionRequested(&TypedEventHandler::<
        WiFiDirectConnectionListener,
        WiFiDirectConnectionRequestedEventArgs,
    >::new(move |_, args| {
        if let Some(args) = args.as_ref()
            && let Ok(req) = args.GetConnectionRequest()
            && let Ok(dev_info) = req.DeviceInformation()
            && let Ok(dev_id) = dev_info.Id()
        {
            let dev_name = dev_info
                .Name()
                .map(|h| h.to_string())
                .unwrap_or_default();
            // Only auto-accept Wi-Fi Direct requests from laptops already paired in WinGlide.
            let is_allowed = allowed_cb.lock().is_ok_and(|list| {
                !list.is_empty() && list.iter().any(|p| wfd_names_match(&dev_name, p))
            });
            if !is_allowed {
                return Ok(());
            }
            let eps_inner = Arc::clone(&eps_cb);
            let rem_inner = Arc::clone(&rem_cb);
            let peers_inner = Arc::clone(&peers_cb);
            let status_inner = Arc::clone(&status_cb);
            std::thread::spawn(move || {
                let _ = connect_wfd_device(
                    &dev_info,
                    &dev_id,
                    &dev_name,
                    15, // responder becomes Group Owner cleanly
                    &eps_inner,
                    &rem_inner,
                    &peers_inner,
                    &status_inner,
                );
            });
        }
        Ok(())
    }))?;

    publisher.Start()?;
    set_wfd_status(&status, "Listening for paired laptops…");
    Ok((publisher, listener, ssid, peers_hold))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ble_beacon_and_udp_fastlane_anti_replay_and_multipath_selection() {
        let mid = crypto::generate_machine_id();
        let raw = encode_ble_beacon(
            &mid,
            "Zephyrus-G16",
            Ipv4Addr::new(192, 168, 1, 42),
            24840,
            true,
            true,
        );
        let parsed = decode_ble_beacon(&raw, -46).expect("valid BLE beacon");
        assert_eq!(parsed.host_ipv4, "192.168.1.42");
        assert_eq!(parsed.port, 24840);
        assert!(parsed.pairing_active);
        assert!(parsed.wfd_active);
        assert_eq!(BleNearbySighting::proximity_label(parsed.rssi_dbm), "Desk Range");

        let tok = crypto::b64_encode(&[9u8; 32]);
        let id_a = crypto::generate_machine_id();
        let id_b = crypto::generate_machine_id();
        let mut sess_a = UdpPeerSession::from_token(&tok, &id_a, &id_b).unwrap();
        let mut sess_b = UdpPeerSession::from_token(&tok, &id_b, &id_a).unwrap();

        let mut wire_scratch = Vec::new();
        let mut inner = Vec::new();
        assert!(encode_fast_wire(
            &WireMsg::MouseMove {
                seq: 7,
                dx: 12,
                dy: -5
            },
            &mut wire_scratch,
            &mut inner
        ));
        let mut pkt = Vec::new();
        assert!(sess_a.seal_datagram(&inner, &mut pkt));

        let sender_short: [u8; 4] = pkt[20..24].try_into().unwrap();
        // Self-loopback (e.g. both Windows PCs holding 192.168.137.1 on WFD GO) MUST be rejected!
        assert!(sess_a.open_datagram(&pkt, sender_short).is_none());
        let opened = sess_b.open_datagram(&pkt, sender_short).expect("valid AEAD UDP");
        match decode_fast_inner(&opened).unwrap() {
            DecodedFastPacket::Wire(WireMsg::MouseMove { seq, dx, dy }) => {
                assert_eq!((seq, dx, dy), (7, 12, -5));
            }
            _ => panic!("wrong decoded variant"),
        }
        // Replay of identical packet MUST be rejected by 64-bit sliding window!
        assert!(sess_b.open_datagram(&pkt, sender_short).is_none());

        // Multi-path Happy-Eyeballs: Wi-Fi Direct P2P (450 us) beats Router Wi-Fi (1800 us)!
        sess_a.record_pong(
            "192.168.1.38:24841".parse().unwrap(),
            DirectPathKind::UdpLanVo,
            1800,
        );
        sess_a.record_pong(
            "192.168.49.1:24841".parse().unwrap(),
            DirectPathKind::WifiDirectP2p,
            450,
        );
        let (best_addr, best_kind, best_rtt) = sess_a.live_fast_target().unwrap();
        assert_eq!(best_kind, DirectPathKind::WifiDirectP2p);
        assert_eq!(best_addr.ip().to_string(), "192.168.49.1");
        assert_eq!(best_rtt, 450);

        // Strict priority: Ethernet LAN beats Wi-Fi Direct even if a touch slower...
        sess_a.record_pong(
            "192.168.0.40:24841".parse().unwrap(),
            DirectPathKind::DirectWired,
            620,
        );
        assert_eq!(sess_a.live_fast_target().unwrap().1, DirectPathKind::DirectWired);
        // ...and a USB-C (Thunderbolt/USB4 link-local) cable beats everything.
        sess_a.record_pong(
            "169.254.20.7:24841".parse().unwrap(),
            DirectPathKind::UsbCable,
            900,
        );
        let (cable_addr, cable_kind, _) = sess_a.live_fast_target().unwrap();
        assert_eq!(cable_kind, DirectPathKind::UsbCable);
        assert_eq!(cable_addr.ip().to_string(), "169.254.20.7");
        assert!(sess_a.has_live_path_to("169.254.20.7"));
        let order: Vec<DirectPathKind> = sess_a.live_paths().iter().map(|p| p.1).collect();
        assert_eq!(
            order,
            vec![
                DirectPathKind::UsbCable,
                DirectPathKind::DirectWired,
                DirectPathKind::WifiDirectP2p,
                DirectPathKind::UdpLanVo,
            ]
        );
    }

    #[test]
    fn classifies_usb_c_lan_and_wifi_adapters_and_link_local_broadcast() {
        assert_eq!(classify_adapter("USB4(TM) P2P Network Adapter Ethernet 3", 6), Some("usbc"));
        assert_eq!(classify_adapter("Thunderbolt(TM) Networking Ethernet 4", 6), Some("usbc"));
        assert_eq!(classify_adapter("Remote NDIS Compatible Device Ethernet 5", 6), Some("usbc"));
        assert_eq!(classify_adapter("Realtek USB GbE Family Controller Ethernet", 6), Some("wired"));
        assert_eq!(classify_adapter("Intel(R) Ethernet Controller I225-V Ethernet", 6), Some("wired"));
        assert_eq!(classify_adapter("Intel(R) Wi-Fi 7 BE200 Wi-Fi", 71), Some("udp_lan"));
        assert_eq!(classify_adapter("Hyper-V Virtual Ethernet Adapter vEthernet (WSL)", 6), None);
        assert_eq!(classify_adapter("Bluetooth Device (Personal Area Network)", 6), None);
        assert_eq!(classify_adapter("Microsoft Wi-Fi Direct Virtual Adapter #2", 71), None);

        let cable = LocalIface {
            ip: "169.254.33.12".into(),
            prefix: 16,
            tag: "usbc",
            name: "Ethernet 3".into(),
            desc: "USB4(TM) P2P Network Adapter".into(),
            speed_mbps: 20_000,
        };
        assert!(cable.is_link_local());
        assert_eq!(cable.broadcast(), Some(Ipv4Addr::new(169, 254, 255, 255)));
        let wifi = LocalIface {
            ip: "192.168.0.244".into(),
            prefix: 24,
            tag: "udp_lan",
            name: "Wi-Fi".into(),
            desc: "Intel Wi-Fi".into(),
            speed_mbps: 2_400,
        };
        let targets = broadcast_targets(&[cable, wifi]);
        assert_eq!(
            targets,
            vec![
                Ipv4Addr::BROADCAST,
                Ipv4Addr::new(169, 254, 255, 255),
                Ipv4Addr::new(192, 168, 0, 255)
            ]
        );
    }

    #[test]
    fn authoritative_offer_upgrades_stale_wifi_tag_to_ethernet_and_honors_preference() {
        let tok = crypto::b64_encode(&[9u8; 32]);
        let mut sess = UdpPeerSession::from_token(&tok, "peer-a", "peer-b").unwrap();

        // 1. Initially added via fallback_host as Wi-Fi (`UdpLanVo`) alongside Wi-Fi Direct.
        sess.update_candidates(
            24841,
            &[("192.168.137.247".into(), "wfd".into())],
            "192.168.0.164",
            &["192.168.137.1".into(), "192.168.0.183".into()],
            24841,
        );
        // 2. Peer then sends authoritative DirectLinkOffer tagging 192.168.0.164 as Ethernet (`wired`)
        //    and 192.168.0.147 as Wi-Fi (`udp_lan`).
        sess.update_candidates(
            24841,
            &[
                ("192.168.0.164".into(), "wired".into()),
                ("192.168.137.247".into(), "wfd".into()),
                ("192.168.0.147".into(), "udp_lan".into()),
            ],
            "192.168.0.164",
            &["192.168.137.1".into(), "192.168.0.183".into()],
            24841,
        );
        // Simulate pongs (even with a stale echoed UdpLanVo tag on 192.168.0.164!).
        sess.record_pong("192.168.0.164:24841".parse().unwrap(), DirectPathKind::UdpLanVo, 670);
        sess.record_pong("192.168.137.247:24841".parse().unwrap(), DirectPathKind::WifiDirectP2p, 2100);
        sess.record_pong("192.168.0.147:24841".parse().unwrap(), DirectPathKind::UdpLanVo, 6400);

        // Under Auto (and Ethernet), Ethernet MUST win over Wi-Fi Direct!
        let (sa, kind, _) = sess.live_fast_target().expect("best path");
        assert_eq!(kind, DirectPathKind::DirectWired);
        assert_eq!(sa.ip().to_string(), "192.168.0.164");

        // User chooses Wi-Fi over default -> Wi-Fi wins immediately!
        sess.set_preference(TransportPreference::Wifi);
        let (sa, kind, _) = sess.live_fast_target().expect("wifi path");
        assert_eq!(kind, DirectPathKind::UdpLanVo);
        assert_eq!(sa.ip().to_string(), "192.168.0.147");

        // User chooses Wi-Fi Direct -> Wi-Fi Direct wins immediately!
        sess.set_preference(TransportPreference::WifiDirect);
        let (sa, kind, _) = sess.live_fast_target().expect("wfd path");
        assert_eq!(kind, DirectPathKind::WifiDirectP2p);
        assert_eq!(sa.ip().to_string(), "192.168.137.247");

        // User chooses Ethernet -> Ethernet wins immediately!
        sess.set_preference(TransportPreference::Ethernet);
        let (sa, kind, _) = sess.live_fast_target().expect("eth path");
        assert_eq!(kind, DirectPathKind::DirectWired);
        assert_eq!(sa.ip().to_string(), "192.168.0.164");

        // Sleep/wake bogus 56-second RTT outlier MUST be ignored without poisoning Ethernet RTT!
        let before_rtt = sess.live_fast_target().unwrap().2;
        sess.record_pong(
            "192.168.0.164:24841".parse().unwrap(),
            DirectPathKind::DirectWired,
            56_484_490,
        );
        let after_rtt = sess.live_fast_target().unwrap().2;
        assert_eq!(after_rtt, before_rtt);
    }
}
