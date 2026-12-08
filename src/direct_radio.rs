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

use crate::crypto;
use crate::protocol::{WireMsg, decode_wire_payload, encode_wire_payload};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const BLE_COMPANY_ID: u16 = 0xFFFF;
pub const BLE_MAGIC: &[u8; 4] = b"WGL1";
pub const UDP_FAST_MAGIC: &[u8; 4] = b"WGU1";
const UDP_FAST_AAD: &[u8] = b"winglide-udp-fast-v1";

const TAG_PROBE: u8 = 0xD1;
const TAG_PONG: u8 = 0xD2;
const TAG_WIRE: u8 = 0xD3;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DirectPathKind {
    #[default]
    TcpLan,
    UdpLanVo,
    DirectWired,
    WifiDirectP2p,
}

impl DirectPathKind {
    pub fn from_tag(s: &str) -> Self {
        match s {
            "wfd" => Self::WifiDirectP2p,
            "wired" => Self::DirectWired,
            _ => Self::UdpLanVo,
        }
    }

    pub fn badge_label(self) -> &'static str {
        match self {
            Self::WifiDirectP2p => "Wi-Fi Direct P2P",
            Self::DirectWired => "Direct Wired UDP",
            Self::UdpLanVo => "Direct UDP · AC_VO",
            Self::TcpLan => "LAN TCP",
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::TcpLan => 0,
            Self::UdpLanVo => 1,
            Self::DirectWired => 2,
            Self::WifiDirectP2p => 3,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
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
        Some(Self {
            key_id,
            cipher,
            tx_prefix: sh,
            expected_peer_short: peer_sh,
            tx_seq: 1,
            rx_window: ReplayWindow::default(),
            candidates: Vec::new(),
            active_fast_path: None,
        })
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
        let mut add = |ip_str: &str, kind: DirectPathKind| {
            if udp_port == local_fast_port && local_own_ips.iter().any(|own| own == ip_str) {
                return;
            }
            if let Ok(ip) = ip_str.parse::<Ipv4Addr>()
                && !ip.is_unspecified()
            {
                let sa = SocketAddr::from((ip, udp_port));
                if !self.candidates.iter().any(|(existing, _, _, _)| *existing == sa) {
                    self.candidates.push((sa, kind, None, None));
                }
            }
        };
        for (ip, tag) in list {
            add(ip, DirectPathKind::from_tag(tag));
        }
        if !fallback_host.is_empty() {
            add(fallback_host, DirectPathKind::UdpLanVo);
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
        let now = Instant::now();
        if let Some(entry) = self.candidates.iter_mut().find(|(sa, _, _, _)| *sa == from) {
            entry.1 = kind;
            entry.2 = Some(rtt_us);
            entry.3 = Some(now);
        } else {
            self.candidates.push((from, kind, Some(rtt_us), Some(now)));
        }
        self.recompute_best_path();
    }

    pub fn recompute_best_path(&mut self) {
        // Expire stale paths (> 4.5s without pong) and pick lowest effective score
        // (Wi-Fi Direct P2P & Direct Wired get a 350 us preference bonus over shared router Wi-Fi!).
        let best = self
            .candidates
            .iter()
            .filter_map(|&(sa, kind, rtt_opt, at_opt)| {
                let rtt = rtt_opt?;
                let at = at_opt?;
                if at.elapsed().as_millis() > 2800 {
                    return None;
                }
                let bonus = match kind {
                    DirectPathKind::WifiDirectP2p => 400,
                    DirectPathKind::DirectWired => 350,
                    _ => 0,
                };
                Some((rtt.saturating_sub(bonus), sa, kind, rtt))
            })
            .min_by_key(|x| x.0);

        self.active_fast_path = best.map(|(_, sa, kind, rtt)| (sa, kind, rtt));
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

#[cfg(target_os = "macos")]
pub fn configure_realtime_udp_socket(sock: &UdpSocket) {
    use std::os::fd::AsRawFd;
    const SO_NET_SERVICE_TYPE: libc::c_int = 0x1116;
    const NET_SERVICE_TYPE_VO: libc::c_int = 3;
    let fd = sock.as_raw_fd();
    unsafe {
        let tos: libc::c_int = 0xB8;
        let _ = libc::setsockopt(
            fd,
            libc::IPPROTO_IP,
            libc::IP_TOS,
            &tos as *const libc::c_int as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
        let svc: libc::c_int = NET_SERVICE_TYPE_VO;
        let _ = libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            SO_NET_SERVICE_TYPE,
            &svc as *const libc::c_int as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn configure_realtime_udp_socket(_sock: &UdpSocket) {}

/// Enumerate all active local IPv4 interfaces classified as `(ip, "wfd" | "wired" | "udp_lan")`.
#[cfg(windows)]
pub fn enumerate_local_candidate_ips(wfd_extra: &[String]) -> Vec<(String, String)> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    let mut results: Vec<(String, String)> = Vec::new();
    for ip in wfd_extra {
        if !ip.is_empty() && !results.iter().any(|(x, _)| x == ip) {
            results.push((ip.clone(), "wfd".into()));
        }
    }

    unsafe {
        let mut buf_len: u32 = 32 * 1024;
        let mut buf = vec![0u8; buf_len as usize];
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let ret = GetAdaptersAddresses(
            AF_INET as u32,
            flags,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
            &mut buf_len,
        );
        if ret == 0 {
            let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
            while !cur.is_null() {
                let ad = &*cur;
                if ad.OperStatus == IfOperStatusUp && ad.IfType != 24 {
                    let desc = pwstr_to_string(ad.Description);
                    let friendly = pwstr_to_string(ad.FriendlyName);
                    let combined = format!("{desc} {friendly}").to_ascii_lowercase();
                    // Skip Hyper-V / WSL / VirtualBox / VMware / VPN local bridge adapters!
                    if combined.contains("vethernet")
                        || combined.contains("wsl")
                        || combined.contains("hyper-v")
                        || combined.contains("virtualbox")
                        || combined.contains("vmware")
                        || combined.contains("vpn")
                        || combined.contains("mcafee")
                    {
                        cur = ad.Next;
                        continue;
                    }
                    let is_wfd = combined.contains("wi-fi direct")
                        || combined.contains("vwifi")
                        || combined.contains("hosted network")
                        || combined.contains("local area connection*");
                    let is_wired = ad.IfType == 6 && !is_wfd; // IF_TYPE_ETHERNET_CSMACD

                    let mut ua = ad.FirstUnicastAddress;
                    while !ua.is_null() {
                        let u = &*ua;
                        if !u.Address.lpSockaddr.is_null()
                            && (*u.Address.lpSockaddr).sa_family == AF_INET
                        {
                            let sin = &*(u.Address.lpSockaddr as *const SOCKADDR_IN);
                            let octets = sin.sin_addr.S_un.S_addr.to_ne_bytes();
                            let ip = Ipv4Addr::new(octets[0], octets[1], octets[2], octets[3]);
                            if !ip.is_loopback() && !ip.is_unspecified() {
                                let ip_s = ip.to_string();
                                // Skip VirtualBox Host-Only `192.168.56.*` & unassociated WFD GO `192.168.137.1`
                                // (genuine associated WFD peer endpoints are already injected via `wfd_extra`!).
                                if ip_s.starts_with("192.168.56.") || is_wfd {
                                    ua = u.Next;
                                    continue;
                                }
                                let tag = if is_wired { "wired" } else { "udp_lan" };
                                if !results.iter().any(|(x, _)| x == &ip_s) {
                                    results.push((ip_s, tag.into()));
                                }
                            }
                        }
                        ua = u.Next;
                    }
                }
                cur = ad.Next;
            }
        }
    }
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

#[cfg(target_os = "macos")]
pub fn enumerate_local_candidate_ips(wfd_extra: &[String]) -> Vec<(String, String)> {
    use std::ffi::CStr;

    let mut results: Vec<(String, String)> = Vec::new();
    for ip in wfd_extra {
        if !ip.is_empty() && !results.iter().any(|(x, _)| x == ip) {
            results.push((ip.clone(), "wfd".into()));
        }
    }

    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 || ifap.is_null() {
            return results;
        }
        let mut cur = ifap;
        while !cur.is_null() {
            let ifa = &*cur;
            let flags = ifa.ifa_flags as i32;
            let is_up = (flags & libc::IFF_UP) != 0;
            let is_loop = (flags & libc::IFF_LOOPBACK) != 0;
            if is_up && !is_loop && !ifa.ifa_addr.is_null() && !ifa.ifa_name.is_null() {
                let sa_family = (*ifa.ifa_addr).sa_family as i32;
                if sa_family == libc::AF_INET {
                    let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy();
                    let skip = name.starts_with("utun")
                        || name.starts_with("ipsec")
                        || name.starts_with("awdl")
                        || name.starts_with("llw")
                        || name.starts_with("anpi")
                        || name.starts_with("gif")
                        || name.starts_with("stf")
                        || name.starts_with("vmenet");
                    if !skip {
                        let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                        let octets = sin.sin_addr.s_addr.to_ne_bytes();
                        let ip = Ipv4Addr::new(octets[0], octets[1], octets[2], octets[3]);
                        if !ip.is_loopback() && !ip.is_unspecified() {
                            let ip_s = ip.to_string();
                            let tag = if name.starts_with("bridge") {
                                "wired"
                            } else {
                                "udp_lan"
                            };
                            if !results.iter().any(|(x, _)| x == &ip_s) {
                                results.push((ip_s, tag.into()));
                            }
                        }
                    }
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    results
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn enumerate_local_candidate_ips(wfd_extra: &[String]) -> Vec<(String, String)> {
    wfd_extra
        .iter()
        .map(|ip| (ip.clone(), "wfd".into()))
        .collect()
}

// =========================================================================
// WinRT Bluetooth LE Publisher + Watcher & Wi-Fi Direct Virtual P2P Radio
// =========================================================================

pub struct ContinuityRadios {
    pub ble_active: bool,
    pub wfd_active: bool,
    pub wfd_ssid: String,
    pub wfd_endpoints: Arc<Mutex<Vec<String>>>,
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
        on_ble_sighting: F,
    ) -> Self
    where
        F: Fn(BleNearbySighting) + Send + Sync + 'static,
    {
        let mut out = Self::start_disabled();
        let my_short = machine_short_id(machine_id);
        let ipv4 = lan_ip
            .parse::<Ipv4Addr>()
            .unwrap_or(Ipv4Addr::UNSPECIFIED);

        // 1. Start Concurrent Wi-Fi Direct Virtual Adapter Autonomous Group Owner (`5 GHz` P2P)
        if enable_wfd {
            if let Ok((pub_h, list_h, ssid, eps, peers_hold)) =
                start_wifi_direct_go(machine_id)
            {
                out.wfd_active = true;
                out.wfd_ssid = ssid;
                out.wfd_endpoints = eps;
                out._wfd_pub = Some(pub_h);
                out._wfd_listener = Some(list_h);
                out._wfd_peers = peers_hold;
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
        _on_ble_sighting: F,
    ) -> Self
    where
        F: Fn(BleNearbySighting) + Send + Sync + 'static,
    {
        Self::start_disabled()
    }

    pub fn wfd_extra_ips(&self) -> Vec<String> {
        self.wfd_endpoints
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    #[cfg(windows)]
    pub fn try_associate_peer_wfd(&self, peer_ssid: &str) {
        if !self.wfd_active || peer_ssid.trim().is_empty() {
            return;
        }
        let target = peer_ssid.trim().to_string();
        let eps = Arc::clone(&self.wfd_endpoints);
        let hold = Arc::clone(&self._wfd_peers);
        std::thread::spawn(move || {
            use windows::Devices::Enumeration::DeviceInformation;
            use windows::Devices::WiFiDirect::WiFiDirectDevice;
            let Ok(selector) = WiFiDirectDevice::GetDeviceSelector() else {
                return;
            };
            let Ok(find_op) = DeviceInformation::FindAllAsyncAqsFilter(&selector) else {
                return;
            };
            let Ok(list) = find_op.get() else {
                return;
            };
            let count = list.Size().unwrap_or(0);
            for i in 0..count {
                if let Ok(info) = list.GetAt(i)
                    && let Ok(nm) = info.Name()
                {
                    let name_s = nm.to_string();
                    if (name_s.contains(&target) || name_s.contains("DIRECT-WG-"))
                        && let Ok(id) = info.Id()
                        && let Ok(op) = WiFiDirectDevice::FromIdAsync(&id)
                        && let Ok(wfd_dev) = op.get()
                    {
                        if let Ok(pairs) = wfd_dev.GetConnectionEndpointPairs() {
                            let pn = pairs.Size().unwrap_or(0);
                            for j in 0..pn {
                                if let Ok(ep) = pairs.GetAt(j)
                                    && let Ok(local_hn) = ep.LocalHostName()
                                    && let Ok(raw_ip) = local_hn.RawName()
                                {
                                    let s = raw_ip.to_string();
                                    if let Ok(mut g) = eps.lock()
                                        && !g.contains(&s)
                                    {
                                        g.push(s);
                                    }
                                }
                            }
                        }
                        if let Ok(mut ph) = hold.lock() {
                            ph.push(wfd_dev);
                        }
                        break;
                    }
                }
            }
        });
    }

    #[cfg(not(windows))]
    pub fn try_associate_peer_wfd(&self, _peer_ssid: &str) {}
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
#[allow(clippy::type_complexity)]
fn start_wifi_direct_go(
    machine_id: &str,
) -> windows::core::Result<(
    windows::Devices::WiFiDirect::WiFiDirectAdvertisementPublisher,
    windows::Devices::WiFiDirect::WiFiDirectConnectionListener,
    String,
    Arc<Mutex<Vec<String>>>,
    Arc<Mutex<Vec<windows::Devices::WiFiDirect::WiFiDirectDevice>>>,
)> {
    use windows::Devices::WiFiDirect::{
        WiFiDirectAdvertisementListenStateDiscoverability, WiFiDirectAdvertisementPublisher,
        WiFiDirectConnectionListener, WiFiDirectConnectionRequestedEventArgs, WiFiDirectDevice,
    };
    use windows::Foundation::TypedEventHandler;
    use windows::Security::Credentials::PasswordCredential;
    use windows::core::HSTRING;

    let sh = machine_short_id(machine_id);
    let ssid = format!("DIRECT-WG-{:02X}{:02X}", sh[0], sh[1]);
    let pass_raw = crypto::random_bytes::<12>();
    let pass_hex: String = pass_raw.iter().map(|b| format!("{b:02x}")).collect();

    let publisher = WiFiDirectAdvertisementPublisher::new()?;
    let adv = publisher.Advertisement()?;
    adv.SetListenStateDiscoverability(WiFiDirectAdvertisementListenStateDiscoverability::Intensive)?;
    adv.SetIsAutonomousGroupOwnerEnabled(true)?;

    if let Ok(legacy) = adv.LegacySettings() {
        let cred = PasswordCredential::CreatePasswordCredential(
            &HSTRING::from("winglide"),
            &HSTRING::from("p2p"),
            &HSTRING::from(pass_hex),
        )?;
        let _ = legacy.SetSsid(&HSTRING::from(ssid.as_str()));
        let _ = legacy.SetPassphrase(&cred);
        let _ = legacy.SetIsEnabled(true);
    }

    let endpoints: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let peers_hold: Arc<Mutex<Vec<WiFiDirectDevice>>> = Arc::new(Mutex::new(Vec::new()));
    let eps_cb = Arc::clone(&endpoints);
    let peers_cb = Arc::clone(&peers_hold);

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
            let eps_inner = Arc::clone(&eps_cb);
            let peers_inner = Arc::clone(&peers_cb);
            std::thread::spawn(move || {
                if let Ok(op) = WiFiDirectDevice::FromIdAsync(&dev_id)
                    && let Ok(wfd_dev) = op.get()
                {
                    if let Ok(pairs) = wfd_dev.GetConnectionEndpointPairs() {
                        let n = pairs.Size().unwrap_or(0);
                        for i in 0..n {
                            if let Ok(ep) = pairs.GetAt(i)
                                && let Ok(local_hn) = ep.LocalHostName()
                                && let Ok(raw_ip) = local_hn.RawName()
                            {
                                let s = raw_ip.to_string();
                                if let Ok(mut g) = eps_inner.lock()
                                    && !g.contains(&s)
                                {
                                    g.push(s);
                                }
                            }
                        }
                    }
                    if let Ok(mut ph) = peers_inner.lock() {
                        ph.push(wfd_dev);
                    }
                }
            });
        }
        Ok(())
    }))?;

    publisher.Start()?;
    Ok((publisher, listener, ssid, endpoints, peers_hold))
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
    }
}
