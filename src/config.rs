//! Persistent settings, peer roster, portable data directory, Windows sign-in
//! autostart, and LAN IPv4 / Firewall helpers for WinGlide.

use crate::crypto;
use crate::edge::Side;
use serde::{Deserialize, Serialize};
use std::fs;
use std::net::{IpAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_PORT: u16 = 24840;
pub const INSTANCE_PORT: u16 = 24849;
pub const MAX_PEERS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TriggerStyle {
    #[default]
    DoubleTap,
    Hold,
}

impl TriggerStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DoubleTap => "double_tap",
            Self::Hold => "hold",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CamShareMode {
    #[default]
    Off,
    /// Shares this laptop's physical webcam ON-DEMAND (LED only turns on when an app opens
    /// "WinGlide Camera" on the paired laptop).
    OnDemand,
}

impl CamShareMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::OnDemand => "on_demand",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpeakerShareMode {
    #[default]
    Off,
    /// Streams this laptop's 48 kHz stereo system audio to the paired laptop's attached speaker.
    StreamToPeer,
}

impl SpeakerShareMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::StreamToPeer => "stream_to_peer",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MicShareMode {
    #[default]
    Off,
    FollowCursor,
    AlwaysStream,
}

impl MicShareMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::FollowCursor => "follow_cursor",
            Self::AlwaysStream => "always_stream",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "follow_cursor" => Self::FollowCursor,
            "always_stream" => Self::AlwaysStream,
            _ => Self::Off,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BeamDest {
    #[default]
    Desktop,
    Downloads,
}

impl BeamDest {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Downloads => "downloads",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "downloads" => Self::Downloads,
            _ => Self::Desktop,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Downloads => "Downloads\\WinGlide",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum GlowAccent {
    #[default]
    Cyan,
    Violet,
    Emerald,
    Amber,
}

impl GlowAccent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cyan => "cyan",
            Self::Violet => "violet",
            Self::Emerald => "emerald",
            Self::Amber => "amber",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "violet" => Self::Violet,
            "emerald" => Self::Emerald,
            "amber" => Self::Amber,
            _ => Self::Cyan,
        }
    }

    pub fn rgb_hex(self) -> u32 {
        match self {
            Self::Cyan => 0x22d3ee,
            Self::Violet => 0xa78bfa,
            Self::Emerald => 0x34d399,
            Self::Amber => 0xfbbf24,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PeerEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub label: String,
    pub host: String,
    #[serde(default)]
    pub host_pinned: bool,
    pub port: u16,
    pub token: String,
    #[serde(default)]
    pub side: Option<Side>,
    /// Optional 0-based local display index (`None` = any exposed outer edge on `side`;
    /// `Some(i)` = only cross from local Display `i + 1`'s exposed `side` wall).
    #[serde(default)]
    pub source_monitor: Option<usize>,
    #[serde(default)]
    pub side_set_at: u64,
    #[serde(default)]
    pub side_by: String,
    #[serde(default = "default_true")]
    pub send_enabled: bool,
    #[serde(default = "default_true")]
    pub allow_drive: bool,
    #[serde(default)]
    pub paired_at: u64,
    #[serde(default)]
    pub hw_mac: String,
    /// IDs of other Windows laptops that this peer is also paired with (for 3-PC mesh checks).
    #[serde(default)]
    pub paired_with: Vec<String>,
}

impl PeerEntry {
    pub fn display_name(&self) -> &str {
        if !self.label.trim().is_empty() {
            self.label.trim()
        } else {
            &self.name
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_resistance() -> u32 {
    120
}
fn default_trigger_vk() -> u16 {
    0xA3 // VK_RCONTROL (Right Ctrl)
}
fn default_tap_ms() -> u32 {
    300
}
fn default_unit_speed() -> f32 {
    1.0
}
fn default_theme() -> String {
    "system".into()
}
fn default_mic_target() -> String {
    "auto".into()
}
fn default_mic_source() -> String {
    "default".into()
}
fn default_speaker_gain() -> u16 {
    100
}

/// User-selectable connection path preference.
/// `Auto` follows strict priority: USB-C > Ethernet LAN > Wi-Fi Direct > Wi-Fi (BLE discovery).
/// Choosing a specific path moves it to top priority while still falling back automatically
/// if that cable or radio isn't currently connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TransportPreference {
    #[default]
    Auto,
    UsbC,
    Ethernet,
    WifiDirect,
    Wifi,
}

impl TransportPreference {
    pub fn as_key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::UsbC => "usb_c",
            Self::Ethernet => "ethernet",
            Self::WifiDirect => "wifi_direct",
            Self::Wifi => "wifi",
        }
    }

    pub fn from_key(k: &str) -> Self {
        match k {
            "usb_c" | "usbc" => Self::UsbC,
            "ethernet" | "lan" | "wired" => Self::Ethernet,
            "wifi_direct" | "wfd" => Self::WifiDirect,
            "wifi" => Self::Wifi,
            _ => Self::Auto,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Best Path)",
            Self::UsbC => "USB-C First",
            Self::Ethernet => "Ethernet First",
            Self::WifiDirect => "Wi-Fi Direct First",
            Self::Wifi => "Wi-Fi First",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub machine_id: String,
    #[serde(default)]
    pub machine_name: String,
    #[serde(default = "default_port")]
    pub listen_port: u16,
    #[serde(default)]
    pub paused: bool,
    #[serde(default = "default_resistance")]
    pub resistance_px: u32,
    #[serde(default = "default_true")]
    pub block_while_dragging: bool,
    #[serde(default)]
    pub hold_fullscreen: bool,
    #[serde(default = "default_true")]
    pub clipboard_sync: bool,
    #[serde(default = "default_true")]
    pub shortcut_enabled: bool,
    #[serde(default = "default_trigger_vk")]
    pub trigger_vk: u16,
    #[serde(default)]
    pub trigger_style: TriggerStyle,
    #[serde(default = "default_tap_ms")]
    pub double_tap_ms: u32,
    #[serde(default = "default_true")]
    pub edge_glow: bool,
    #[serde(default)]
    pub glow_accent: GlowAccent,
    #[serde(default = "default_unit_speed")]
    pub pointer_speed: f32,
    #[serde(default = "default_true")]
    pub dpi_aware_pointer: bool,
    #[serde(default = "default_unit_speed")]
    pub scroll_speed: f32,
    #[serde(default)]
    pub natural_scroll: bool,
    #[serde(default)]
    pub mic_share_mode: MicShareMode,
    #[serde(default = "default_mic_source")]
    pub mic_input_source: String,
    #[serde(default = "default_true")]
    pub allow_remote_mic: bool,
    /// Whether a paired laptop may turn this laptop's microphone sharing on (`privacy`).
    /// `None` until first decided at load.
    #[serde(default)]
    pub allow_peer_start_mic: Option<bool>,
    /// Whether a paired laptop may turn this laptop's webcam sharing on (`privacy`).
    #[serde(default)]
    pub allow_peer_start_cam: Option<bool>,
    #[serde(default = "default_mic_target")]
    pub mic_output_target: String,
    #[serde(default = "default_true")]
    pub auto_default_remote_mic: bool,
    /// Windows' own default mics (console, multimedia, communications) while the WinGlide mic is
    /// selected, so a crash or reload can still give them back (see `mic_default`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_default_mics: Option<[Option<String>; 3]>,
    #[serde(default)]
    pub cam_share_mode: CamShareMode,
    #[serde(default = "default_mic_source")]
    pub cam_input_source: String,
    #[serde(default = "default_true")]
    pub allow_remote_cam: bool,
    #[serde(default)]
    pub cam_receive_from_peer: Option<String>,
    #[serde(default)]
    pub speaker_share_mode: SpeakerShareMode,
    #[serde(default)]
    pub speaker_receive_from_peer: Option<String>,
    #[serde(default = "default_mic_source")]
    pub speaker_output_target: String,
    #[serde(default = "default_true")]
    pub speaker_mute_local: bool,
    #[serde(default = "default_speaker_gain")]
    pub speaker_rx_gain_pct: u16,
    #[serde(default = "default_true")]
    pub allow_remote_speaker: bool,
    #[serde(default)]
    pub beam_dest: BeamDest,
    #[serde(default = "default_true")]
    pub edge_folder_drag: bool,
    #[serde(default)]
    pub sync_clipboard_files: bool,
    #[serde(default = "default_true")]
    pub auto_direct_link: bool,
    #[serde(default)]
    pub transport_preference: TransportPreference,
    #[serde(default = "default_true")]
    pub ble_discovery: bool,
    #[serde(default = "default_true")]
    pub start_at_login: bool,
    #[serde(default = "default_true")]
    pub auto_update: bool,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default)]
    pub close_hint_seen: bool,
    #[serde(default)]
    pub peers: Vec<PeerEntry>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            machine_id: crypto::generate_machine_id(),
            machine_name: default_computer_name(),
            listen_port: DEFAULT_PORT,
            paused: false,
            resistance_px: 120,
            block_while_dragging: true,
            hold_fullscreen: false,
            clipboard_sync: true,
            shortcut_enabled: true,
            trigger_vk: 0xA3,
            trigger_style: TriggerStyle::DoubleTap,
            double_tap_ms: 300,
            edge_glow: true,
            glow_accent: GlowAccent::Cyan,
            pointer_speed: 1.0,
            dpi_aware_pointer: true,
            scroll_speed: 1.0,
            natural_scroll: false,
            mic_share_mode: MicShareMode::Off,
            mic_input_source: "default".into(),
            allow_remote_mic: true,
            allow_peer_start_mic: None,
            allow_peer_start_cam: None,
            mic_output_target: "auto".into(),
            auto_default_remote_mic: true,
            saved_default_mics: None,
            cam_share_mode: CamShareMode::Off,
            cam_input_source: "default".into(),
            allow_remote_cam: true,
            cam_receive_from_peer: None,
            speaker_share_mode: SpeakerShareMode::Off,
            speaker_receive_from_peer: None,
            speaker_output_target: "default".into(),
            speaker_mute_local: true,
            speaker_rx_gain_pct: 100,
            allow_remote_speaker: true,
            beam_dest: BeamDest::Desktop,
            edge_folder_drag: true,
            sync_clipboard_files: false,
            auto_direct_link: true,
            transport_preference: TransportPreference::Auto,
            ble_discovery: true,
            start_at_login: true,
            auto_update: true,
            theme: "system".into(),
            close_hint_seen: false,
            peers: Vec::new(),
        }
    }
}

impl AppConfig {
    pub fn load() -> Self {
        Self::load_from(&settings_file_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let mut cfg: Self = match fs::read_to_string(path) {
            Ok(s) => {
                let clean = s.trim_start_matches('\u{feff}');
                match serde_json::from_str(clean) {
                    Ok(parsed) => parsed,
                    Err(_) => {
                        let _ = fs::copy(path, path.with_extension("bak.json"));
                        Self::default()
                    }
                }
            }
            Err(_) => Self::default(),
        };
        cfg.normalize();
        let _ = cfg.save_to(path);
        cfg
    }

    pub fn normalize(&mut self) {
        // First run with these settings: keep an existing sharing setup working, else start closed.
        self.allow_peer_start_mic = Some(crate::privacy::initial_allow(
            self.allow_peer_start_mic,
            self.mic_share_mode != MicShareMode::Off,
        ));
        self.allow_peer_start_cam = Some(crate::privacy::initial_allow(
            self.allow_peer_start_cam,
            self.cam_share_mode != CamShareMode::Off,
        ));
        if !crypto::is_valid_machine_id(&self.machine_id) {
            self.machine_id = crypto::generate_machine_id();
        }
        if self.machine_name.trim().is_empty() {
            self.machine_name = default_computer_name();
        }
        self.machine_name = truncate_chars(self.machine_name.trim(), 48);
        if self.listen_port == 0 {
            self.listen_port = DEFAULT_PORT;
        }
        self.resistance_px = self.resistance_px.min(500);
        self.double_tap_ms = self.double_tap_ms.clamp(150, 700);
        self.pointer_speed = self.pointer_speed.clamp(0.20, 4.0);
        self.scroll_speed = self.scroll_speed.clamp(0.25, 3.0);
        if self.mic_output_target.trim().is_empty() || self.mic_output_target == "speakers" {
            // Migrate legacy `"speakers"` to strict Virtual-Mic-Only `"auto"` to prevent desk acoustic echo!
            self.mic_output_target = "auto".into();
        }
        if self.mic_input_source.trim().is_empty() {
            self.mic_input_source = "default".into();
        }
        if self.peers.len() > MAX_PEERS {
            self.peers.truncate(MAX_PEERS);
        }
        // Enforce at most one peer per (side, source_monitor) stretch so zones never collide.
        let mut used_stretches: Vec<(Side, Option<usize>)> = Vec::new();
        for p in &mut self.peers {
            if let Some(s) = p.side {
                let conflict = used_stretches.iter().any(|&(us, um)| {
                    us == s && (um.is_none() || p.source_monitor.is_none() || um == p.source_monitor)
                });
                if conflict {
                    p.side = None;
                } else {
                    used_stretches.push((s, p.source_monitor));
                }
            }
        }
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&settings_file_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed to create config dir: {e}"))?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize settings: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| format!("Failed to write temp settings: {e}"))?;
        fs::rename(&tmp, path).map_err(|e| format!("Failed to commit settings: {e}"))
    }

    /// Assign `side` (and optional `source_monitor` scope) to `peer_id` and stamp it.
    pub fn assign_peer_side_scoped(
        &mut self,
        peer_id: &str,
        side: Option<Side>,
        source_monitor: Option<usize>,
    ) -> Option<Side> {
        let now = unix_now();
        if let Some(target_side) = side {
            for other in &mut self.peers {
                if other.id != peer_id
                    && other.side == Some(target_side)
                    && (other.source_monitor.is_none()
                        || source_monitor.is_none()
                        || other.source_monitor == source_monitor)
                {
                    other.side = None;
                }
            }
        }
        let my_id = self.machine_id.clone();
        if let Some(peer) = self.peers.iter_mut().find(|p| p.id == peer_id) {
            peer.side = side;
            peer.source_monitor = source_monitor;
            peer.side_set_at = now.max(peer.side_set_at.saturating_add(1));
            peer.side_by = my_id;
            return peer.side;
        }
        None
    }

    pub fn assign_peer_side(&mut self, peer_id: &str, side: Option<Side>) -> Option<Side> {
        let existing_mon = self
            .peers
            .iter()
            .find(|p| p.id == peer_id)
            .and_then(|p| p.source_monitor);
        self.assign_peer_side_scoped(peer_id, side, existing_mon)
    }

    /// Auto-pick the best free screen side for a newly paired laptop (`Right`, then `Left`,
    /// then `Top`, then `Bottom`) so a 3-laptop desk (`Center` + `Right` + `Left`) works out of the box.
    pub fn next_free_side(&self) -> Option<Side> {
        for candidate in [Side::Right, Side::Left, Side::Top, Side::Bottom] {
            if !self.peers.iter().any(|p| p.side == Some(candidate)) {
                return Some(candidate);
            }
        }
        None
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1)
}

/// The two stamps for one log line, `(window, disk)`. The window shows this PC's local time
/// (`[11:41:52]`); `winglide.log` gets the local date, time and UTC offset
/// (`[2026-12-16 11:41:52 +05:30]`). Until 16 Dec 2026 both were UTC with no date, so a line
/// read the next day, or by someone in India, pointed at the wrong hour.
pub fn log_stamps() -> (String, String) {
    use crate::log_stamp;
    let utc = unix_now();
    let local = local_civil().unwrap_or_else(|| log_stamp::utc_civil(utc));
    let offset = log_stamp::offset_minutes(&local, utc);
    (
        format!("[{}]", log_stamp::ui_stamp(&local)),
        format!("[{}]", log_stamp::disk_stamp(&local, offset)),
    )
}

#[cfg(windows)]
fn local_civil() -> Option<crate::log_stamp::Civil> {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: GetLocalTime only writes the SYSTEMTIME it is handed.
    let st: SYSTEMTIME = unsafe {
        let mut st = std::mem::zeroed::<SYSTEMTIME>();
        GetLocalTime(&mut st);
        st
    };
    (st.wYear >= 1970 && (1..=12).contains(&st.wMonth)).then(|| crate::log_stamp::Civil {
        year: st.wYear as i64,
        month: st.wMonth as u32,
        day: st.wDay as u32,
        hour: st.wHour as u32,
        minute: st.wMinute as u32,
        second: st.wSecond as u32,
    })
}

#[cfg(not(windows))]
fn local_civil() -> Option<crate::log_stamp::Civil> {
    None
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

pub fn default_computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Windows-Laptop".into())
}

pub fn is_portable_mode() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    dir.join("portable.txt").exists() || dir.join("winglide-data").is_dir()
}

pub fn data_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
        && (dir.join("portable.txt").exists() || dir.join("winglide-data").is_dir())
    {
        return dir.join("winglide-data");
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA")
        && !local.trim().is_empty()
    {
        return PathBuf::from(local).join("winglide");
    }
    PathBuf::from(".").join("winglide-data")
}

pub fn settings_file_path() -> PathBuf {
    data_dir().join("settings.json")
}

/// Append a timestamped diagnostic line to `<dir>/winglide.log` (capped at ~512 KB).
pub fn append_disk_log_in(dir: &Path, line: &str) {
    use std::io::Write;
    let _ = fs::create_dir_all(dir);
    let log_path = dir.join("winglide.log");
    if let Ok(meta) = fs::metadata(&log_path)
        && meta.len() > 512 * 1024
    {
        let prev = dir.join("winglide.prev.log");
        let _ = fs::remove_file(&prev);
        let _ = fs::rename(&log_path, &prev);
    }
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Persist the latest live diagnostic snapshot received from a connected peer into `<dir>/peer-<name>.log`.
pub fn write_peer_diag_snapshot(dir: &Path, peer_name: &str, body: &str) {
    let _ = fs::create_dir_all(dir);
    let safe: String = peer_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(36)
        .collect();
    let fname = if safe.is_empty() {
        "peer-remote.log".to_string()
    } else {
        format!("peer-{safe}.log")
    };
    let _ = fs::write(dir.join(fname), body);
}

pub fn resolve_beam_destination_dir(dest: BeamDest) -> PathBuf {
    let home = std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(data_dir);
    match dest {
        BeamDest::Desktop => {
            let d = home.join("Desktop");
            if d.is_dir() {
                d
            } else {
                home.join("Downloads").join("WinGlide")
            }
        }
        BeamDest::Downloads => home.join("Downloads").join("WinGlide"),
    }
}

#[cfg(windows)]
pub fn reveal_in_explorer(path: &Path) {
    use std::os::windows::process::CommandExt;
    if path.exists() {
        let arg = format!("/select,{}", path.display());
        let _ = std::process::Command::new("explorer.exe")
            .arg(arg)
            .creation_flags(0x0800_0000)
            .spawn();
    } else if let Some(parent) = path.parent() {
        open_folder(parent);
    }
}

#[cfg(not(windows))]
pub fn reveal_in_explorer(_path: &Path) {}

/// Detect the primary private LAN IPv4 address via a non-transmitting UDP route lookup.
pub fn primary_lan_ipv4() -> String {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
        && sock.connect("192.0.2.1:80").is_ok()
        && let Ok(addr) = sock.local_addr()
        && let IpAddr::V4(v4) = addr.ip()
        && !v4.is_loopback()
        && !v4.is_unspecified()
    {
        return v4.to_string();
    }
    "127.0.0.1".into()
}

pub fn trigger_vk_label(vk: u16) -> &'static str {
    match vk {
        0xA3 => "Right Ctrl",
        0xA5 => "Right Alt",
        0xA1 => "Right Shift",
        0x91 => "Scroll Lock",
        0x13 => "Pause / Break",
        _ => "Right Ctrl",
    }
}

pub const TRIGGER_VK_CHOICES: &[(u16, &str)] = &[
    (0xA3, "Right Ctrl"),
    (0xA5, "Right Alt"),
    (0xA1, "Right Shift"),
    (0x91, "Scroll Lock"),
    (0x13, "Pause"),
];

pub fn firewall_powershell_command(port: u16) -> String {
    let fast_udp = port.saturating_add(1);
    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| r"$env:LOCALAPPDATA\winglide\bin\winglide.exe".into());
    format!(
        "Get-NetFirewallRule | Where-Object {{ $_.DisplayName -match 'WinGlide|winglide' -and $_.Action -eq 'Block' }} | Remove-NetFirewallRule; Remove-NetFirewallRule -DisplayName 'WinGlide App','WinGlide LAN','WinGlide Direct UDP & Discovery' -ErrorAction SilentlyContinue; New-NetFirewallRule -DisplayName 'WinGlide App' -Direction Inbound -Profile Private,Public -Action Allow -Program '{exe}'; New-NetFirewallRule -DisplayName 'WinGlide LAN' -Direction Inbound -Profile Private,Public -Action Allow -Protocol TCP -LocalPort {port}; New-NetFirewallRule -DisplayName 'WinGlide Direct UDP & Discovery' -Direction Inbound -Profile Private,Public -Action Allow -Protocol UDP -LocalPort {port},{fast_udp}"
    )
}

/// Run the firewall allow-rules (Private + Public/Unidentified networks, needed for USB-C &
/// direct-Ethernet link-local cables) in an elevated PowerShell after the user accepts UAC.
#[cfg(windows)]
pub fn run_firewall_fix_elevated(port: u16) -> Result<(), String> {
    use base64::Engine;
    use std::os::windows::process::CommandExt;
    let script = firewall_powershell_command(port);
    let utf16: Vec<u8> = script
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    let launcher = format!(
        "Start-Process powershell -Verb RunAs -WindowStyle Hidden -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-EncodedCommand','{encoded}'"
    );
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &launcher])
        .creation_flags(0x0800_0000)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not launch elevated PowerShell: {e}"))
}

#[cfg(not(windows))]
pub fn run_firewall_fix_elevated(_port: u16) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
pub fn open_folder(path: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = fs::create_dir_all(path);
    let _ = std::process::Command::new("explorer.exe")
        .arg(path)
        .creation_flags(0x0800_0000)
        .spawn();
}

#[cfg(not(windows))]
pub fn open_folder(_path: &Path) {}

pub fn autostart_command_for(exe: &Path) -> String {
    format!("\"{}\" --background", exe.display())
}

#[cfg(windows)]
pub fn is_autostart_enabled() -> bool {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v",
            "WinGlide",
        ])
        .creation_flags(0x0800_0000)
        .output();
    out.map(|o| o.status.success()).unwrap_or(false)
}

#[cfg(not(windows))]
pub fn is_autostart_enabled() -> bool {
    false
}

#[cfg(windows)]
pub fn set_autostart(enable: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let run_key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    if enable {
        let exe = std::env::current_exe().map_err(|e| format!("Cannot locate winglide.exe: {e}"))?;
        let value = autostart_command_for(&exe);
        let status = std::process::Command::new("reg")
            .args([
                "add", run_key, "/v", "WinGlide", "/t", "REG_SZ", "/d", &value, "/f",
            ])
            .creation_flags(0x0800_0000)
            .status()
            .map_err(|e| format!("Failed to update startup registry: {e}"))?;
        if !status.success() {
            return Err("Registry rejected startup entry".into());
        }
    } else {
        let _ = std::process::Command::new("reg")
            .args(["delete", run_key, "/v", "WinGlide", "/f"])
            .creation_flags(0x0800_0000)
            .status();
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_autostart(_enable: bool) -> Result<(), String> {
    Ok(())
}

/// Ensure Start-at-Windows-Login is registered by default (`--background` pointing to the active
/// `winglide.exe`) whenever `cfg.start_at_login` is true and we are not running in portable mode.
pub fn sync_autostart_on_boot(cfg: &AppConfig) -> bool {
    if is_portable_mode() {
        return is_autostart_enabled();
    }
    if cfg.start_at_login {
        let _ = set_autostart(true);
    }
    is_autostart_enabled()
}

/// Spawn a fresh instance of `winglide.exe --restarting` so the caller can exit cleanly and reload.
pub fn spawn_self_restart(background_only: bool) {
    if let Ok(exe) = std::env::current_exe() {
        // Clean up any previous `.old.exe` left from an earlier binary hot-update
        let old = exe.with_extension("old.exe");
        let _ = fs::remove_file(old);

        #[cfg(windows)]
        {
            // Spawn with `bInheritHandles = FALSE` via `CreateProcessW` so the restarted instance
            // NEVER inherits open UDP 24840/24841 or TCP 24840 socket handles from the exiting process!
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::{
                CREATE_NO_WINDOW, CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION,
                STARTUPINFOW,
            };

            let mut cmdline = format!("\"{}\" --restarting", exe.display());
            if background_only {
                cmdline.push_str(" --background");
            }
            let mut wide: Vec<u16> = cmdline.encode_utf16().chain(std::iter::once(0)).collect();
            let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
            si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
            let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                CreateProcessW(
                    std::ptr::null(),
                    wide.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0, // bInheritHandles = FALSE
                    CREATE_NO_WINDOW | DETACHED_PROCESS,
                    std::ptr::null(),
                    std::ptr::null(),
                    &si,
                    &mut pi,
                )
            };
            if ok != 0 {
                unsafe {
                    let _ = CloseHandle(pi.hThread);
                    let _ = CloseHandle(pi.hProcess);
                }
                return;
            }
        }

        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("--restarting");
        if background_only {
            cmd.arg("--background");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let _ = cmd.spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_at_login_is_enabled_by_default_and_respects_user_opt_out() {
        assert!(AppConfig::default().start_at_login);

        let legacy: AppConfig = serde_json::from_str("{}").expect("parse legacy config");
        assert!(legacy.start_at_login);

        let opted_out: AppConfig =
            serde_json::from_str(r#"{"start_at_login": false}"#).expect("parse opt-out config");
        assert!(!opted_out.start_at_login);

        let exe = Path::new(r"C:\Users\demo\AppData\Local\winglide\bin\winglide.exe");
        assert_eq!(
            autostart_command_for(exe),
            r#""C:\Users\demo\AppData\Local\winglide\bin\winglide.exe" --background"#
        );
    }
}
