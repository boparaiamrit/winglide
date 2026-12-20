//! WinGlide Mesh Runtime:
//! - Bluetooth LE proximity discovery + UDP LAN auto-discovery + Wake-on-LAN
//! - Concurrent Wi-Fi Direct P2P virtual adapter + DSCP EF (`AC_VO`) encrypted Direct UDP Fast-Lane
//! - Dual-purpose single-port TCP listener (6-digit EKE pairing + ChaCha20-Poly1305 peer links)
//! - Full 3-laptop mesh ownership & seamless `Laptop A -> Laptop B -> Laptop C` edge chaining

use crate::audio_bridge::{
    self, AudioInventory, MicCaptureStream, MicPlayoutStream, SpeakerLoopbackStream,
    SpeakerPlayoutStream, VOICE_SAMPLE_RATE,
};
use crate::cam_bridge::{self, CamCaptureStream, CameraInventory, VirtualCameraSession};
use crate::clipboard_sync::{ClipboardPayload, ClipboardWorker};
use crate::config::{
    self, AppConfig, CamShareMode, MAX_PEERS, MicShareMode, PeerEntry, SpeakerShareMode,
};
use crate::crypto::{
    self, LINK_MAGIC, LINK_VERSION, PREAMBLE_LEN, PairClientState, PairIdentity, Preamble,
};
use crate::direct_radio::{
    self, BleNearbySighting, ContinuityRadios, DecodedFastPacket, DirectPathKind, UDP_FAST_MAGIC,
    UdpPeerSession, decode_fast_inner, encode_fast_pong, encode_fast_probe, encode_fast_wire,
    machine_short_id,
};
use crate::edge::{
    EdgeEngine, EdgeOutcome, EdgeZoneConfig, MonitorRect, Side, active_edge_monitor,
    landing_position,
};
use crate::file_beam::{
    self, BEAM_CHUNK_BYTES, BeamReceiverHub, CompletedTransferView, MAX_BEAM_TOTAL_BYTES,
    MAX_CLIPBOARD_FILES_BYTES, ManifestItem, TransferProgressView,
};
use crate::mic_default::{MicAction, MicDefaultPolicy, StopGrace};
use crate::protocol::{
    DiscoveryBeacon, MAX_CLIPBOARD_FRAME, MouseBtn, PROTO_CAPS_NO_SPEAKER_ECHO, PROTO_CAPS_V010_SPEAKER,
    PROTO_CAPS_V0107_SPEAKER_KEYS, PROTO_CAPS_V050, PROTO_CAPS_V060, PROTO_CAPS_V070, PROTO_CAPS_V090_WEBCAM, PairWireMsg,
    PeerDiagReport, WireMsg, read_encrypted_msg,
    read_encrypted_msg_reuse, read_pair_msg, write_encrypted_msg, write_encrypted_msg_reuse,
    write_pair_msg,
};
use crate::win_input::{
    CaptureControl, CapturedEvent, InputDriver, LIVE_GHOST_OFFSET_X, LIVE_GHOST_OFFSET_Y,
    elevate_input_thread_priority, monotonic_ms, move_live_drag_ghost,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use x25519_dalek::{X25519_BASEPOINT_BYTES, x25519};

#[derive(Clone, Debug, Default)]
pub struct NearbyLaptop {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub pair_id: Option<String>,
    pub machine_id: Option<String>,
    pub last_seen_secs_ago: u64,
    pub via_ble: bool,
    pub wfd_active: bool,
    pub rssi_dbm: Option<i16>,
}

#[derive(Clone, Debug, Default)]
pub struct PeerRuntimeStatus {
    pub connected_out: bool,
    pub connected_in: bool,
    pub accepts_input: bool,
    pub rtt_ms: Option<f32>,
    pub status_text: String,
    pub transport_badge: String,
    pub monitors: Vec<MonitorRect>,
    pub proto_caps: u32,
    /// Medium carrying the reliable encrypted TCP link (keys, clipboard, folders, mic control).
    pub link_kind: DirectPathKind,
    pub link_ip: String,
    /// Medium carrying the sub-ms mouse/audio fast-lane.
    pub fast_kind: Option<DirectPathKind>,
    /// Every live (recently ponged) path to this laptop in priority order: `(kind, ip, rtt_ms)`.
    pub live_paths: Vec<(DirectPathKind, String, f32)>,
}

#[derive(Clone, Debug)]
pub struct ActiveGlow {
    pub side: Side,
    pub monitor: MonitorRect,
    pub pressure: f32,
    pub flash: bool,
}

#[derive(Clone, Debug)]
pub struct EdgeDropPortal {
    pub peer_id: String,
    pub peer_name: String,
    pub side: Side,
    pub monitor: MonitorRect,
    pub cursor_pos: (i32, i32),
    pub dest_label: String,
}

#[derive(Clone, Debug)]
pub struct LiveDragGhost {
    pub transfer_id: u64,
    pub from_name: String,
    pub title: String,
    pub file_count: u32,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub is_folder: bool,
    pub cursor_pos: (i32, i32),
    pub target_label: String,
    pub dropped_flash: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PairSessionView {
    pub pin: String,
    pub pair_id: String,
    pub seconds_left: u64,
}

#[derive(Clone, Debug, Default)]
pub struct MeshSnapshot {
    pub revision: u64,
    pub config: AppConfig,
    pub lan_ip: String,
    pub bound_port: u16,
    pub local_monitors: Vec<MonitorRect>,
    /// Active local network adapters classified USB-C / Ethernet / Wi-Fi (priority order).
    pub local_ifaces: Vec<direct_radio::LocalIface>,
    /// `None` when input is local on this laptop; `Some(peer_id)` when driving a remote laptop.
    pub driving_peer: Option<String>,
    /// `Some(peer_id)` when another laptop currently controls this laptop.
    pub driven_by_peer: Option<String>,
    pub peer_status: BTreeMap<String, PeerRuntimeStatus>,
    pub nearby: Vec<NearbyLaptop>,
    pub active_pair_code: Option<PairSessionView>,
    pub pair_notice: Option<(bool, String)>,
    pub active_glow: Option<ActiveGlow>,
    pub audio_inventory: AudioInventory,
    pub mic_tx_active: bool,
    pub mic_tx_device: String,
    pub mic_tx_level: u32,
    pub mic_rx_active: bool,
    pub mic_rx_sink: String,
    pub mic_rx_is_virtual_cable: bool,
    pub mic_rx_level: u32,
    pub camera_inventory: CameraInventory,
    pub cam_tx_active: bool,
    pub cam_tx_device: String,
    pub cam_tx_fps_x10: u32,
    pub cam_vcam_active: bool,
    pub cam_vcam_name: String,
    pub cam_rx_in_demand: bool,
    pub cam_rx_active: bool,
    pub cam_error: String,
    pub speaker_tx_active: bool,
    pub speaker_tx_mode: String,
    pub speaker_tx_level: u32,
    pub speaker_tx_local_muted: bool,
    pub speaker_rx_active: bool,
    pub speaker_rx_sink: String,
    pub speaker_rx_level: u32,
    pub speaker_error: String,
    pub ble_radio_active: bool,
    pub wfd_radio_active: bool,
    pub wfd_ssid: String,
    pub wfd_status: String,
    pub fast_udp_port: u16,
    pub pointer_calib_x1000: u32,
    pub edge_drop_portal: Option<EdgeDropPortal>,
    pub live_drag_ghost: Option<LiveDragGhost>,
    pub active_beam: Option<TransferProgressView>,
    pub recent_transfers: VecDeque<CompletedTransferView>,
    pub peer_diags: BTreeMap<String, PeerDiagReport>,
    pub local_audio_diag: Vec<String>,
    pub local_self_test: String,
    pub logs: VecDeque<String>,
}

pub enum MeshCommand {
    UpdateConfig(AppConfig),
    AssignSide {
        peer_id: String,
        side: Option<Side>,
    },
    AssignPeerMonitor {
        peer_id: String,
        source_monitor: Option<usize>,
    },
    SetPeerFlags {
        peer_id: String,
        send_enabled: bool,
        allow_drive: bool,
    },
    RemovePeer(String),
    StartPairHost,
    CancelPairHost,
    JoinPair {
        host: String,
        port: u16,
        pin: String,
    },
    SendInputTo(String),
    BringInputHome,
    SetPaused(bool),
    WakePeer(String),
    BeamPaths {
        peer_id: String,
        paths: Vec<PathBuf>,
        is_clipboard: bool,
    },
    StartLiveDragTo {
        peer_id: String,
        paths: Vec<PathBuf>,
    },
    RequestRemoteMic {
        peer_id: String,
        mode: MicShareMode,
    },
    RequestRemoteCam {
        peer_id: String,
        enable: bool,
    },
    OfferLocalCam {
        peer_id: String,
        enable: bool,
    },
    UseRemoteSpeaker {
        peer_id: String,
        enable: bool,
    },
    ShareLocalSpeaker {
        peer_id: String,
        enable: bool,
    },
    SetPeerDevice {
        peer_id: String,
        kind: String,
        device: String,
    },
    SetBeamDestOverride(Option<PathBuf>),
    RefreshAudioInventory,
    RefreshCameraInventory,
    SetWindowsDefaultMic(String),
    SetLocalMicMode(MicShareMode),
    RunLocalAudioAction(String),
    SendRemoteAudioAction {
        peer_id: String,
        action: String,
    },
    PrepareHelperUninstall {
        scope: crate::helpers_cleanup::HelperScope,
        done: Arc<(Mutex<bool>, std::sync::Condvar)>,
    },
    RestartSelf,
    ReloadAll,
    ReconnectPaths,
    PushUpdateToPeer(String),
    Shutdown,
}

/// Camera frames waiting on the links (see cam_pacing::FrameGate).
static CAM_FRAME_GATE: crate::cam_pacing::FrameGate = crate::cam_pacing::FrameGate::new();

pub struct MeshHandle {
    pub cmd_tx: Sender<MeshCommand>,
    pub snapshot: Arc<RwLock<MeshSnapshot>>,
    /// Set once the coordinator has finished `Shutdown` (released keys, restored the default
    /// mic), so quitting can wait for it instead of cutting it off.
    pub stopped: Arc<AtomicBool>,
}

impl MeshHandle {
    /// Waits up to `timeout` for the coordinator to finish shutting down.
    pub fn wait_stopped(stopped: &AtomicBool, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !stopped.load(Ordering::SeqCst) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(15));
        }
    }
}

struct ActivePairHost {
    pin: String,
    pair_id: String,
    expires_at: Instant,
    consumed: bool,
}

struct NearbyRecord {
    name: String,
    host: String,
    port: u16,
    pair_id: Option<String>,
    machine_id: Option<String>,
    via_ble: bool,
    wfd_active: bool,
    rssi_dbm: Option<i16>,
    seen_at: Instant,
}

struct OutLinkEntry {
    conn_id: u64,
    tx: Sender<WireMsg>,
    accepts: bool,
    rtt_us: Option<u64>,
    monitors: Vec<MonitorRect>,
    peer_caps: u32,
    /// Remote IP the reliable TCP link is connected through, plus its path tag.
    via_ip: String,
    via_tag: String,
    /// Socket control handle so the coordinator can migrate the link onto a better cable path.
    ctl: Option<TcpStream>,
}

struct InLinkEntry {
    conn_id: u64,
    tx: Sender<WireMsg>,
    peer_caps: u32,
}

enum InternalEvent {
    /// A virtual camera started on a worker thread (it can take seconds).
    VirtualCameraStarted {
        peer_id: String,
        result: Result<VirtualCameraSession, String>,
    },
    /// A webcam capture started on a worker thread (opening waits up to 4 s).
    CameraTxStarted {
        source: String,
        result: Result<CamCaptureStream, String>,
    },
    /// A shared speaker playout stream started on a worker thread so WASAPI open never stalls input.
    SpeakerRxStarted {
        target: String,
        result: Result<SpeakerPlayoutStream, String>,
    },
    OutLinkUp {
        conn_id: u64,
        peer_id: String,
        name: String,
        accepts: bool,
        monitors: Vec<MonitorRect>,
        paired_ids: Vec<String>,
        peer_caps: u32,
        tx: Sender<WireMsg>,
        via_ip: String,
        via_tag: String,
        ctl: Option<TcpStream>,
    },
    OutLinkMsg {
        peer_id: String,
        msg: WireMsg,
    },
    OutLinkDown {
        conn_id: Option<u64>,
        peer_id: String,
        reason: String,
    },
    InLinkUp {
        conn_id: u64,
        peer_id: String,
        name: String,
        host_ip: String,
        port: u16,
        paired_ids: Vec<String>,
        peer_caps: u32,
        tx: Sender<WireMsg>,
    },
    InLinkMsg {
        peer_id: String,
        msg: WireMsg,
    },
    InLinkDown {
        conn_id: u64,
        peer_id: String,
    },
    BeaconSeen {
        from_ip: String,
        beacon: DiscoveryBeacon,
    },
    PairCompleted {
        peer: PeerEntry,
        as_host: bool,
    },
    PairFailed(String),
    AudioInventoryReady(AudioInventory),
    AudioActionCompleted {
        inv: Option<AudioInventory>,
        diag_lines: Vec<String>,
        self_test: Option<String>,
        log_msg: Option<String>,
    },
    CameraInventoryReady(CameraInventory),
    CameraTxFrameReady,
    LocalMicFrame(Vec<i16>),
    LocalSpeakerFrame {
        sample_rate: u16,
        channels: u8,
        seq: u32,
        samples: Vec<i16>,
    },
    ClipboardCaptured {
        peer_id: String,
        payload: ClipboardPayload,
        via_inbound: bool,
    },
    BleSighting(BleNearbySighting),
    RadiosState {
        ble: bool,
        wfd: bool,
        ssid: String,
        wfd_ips: Vec<String>,
        wfd_remotes: Vec<(String, String)>,
        wfd_status: String,
    },
    UdpFastPacket {
        src: SocketAddr,
        data: Vec<u8>,
    },
    ClipboardFilesCaptured {
        peer_id: String,
        hash: u64,
        paths: Vec<PathBuf>,
    },
    BeamTxProgress(TransferProgressView),
    BeamTxCompleted(CompletedTransferView),
    BeamTxFailed(String),
    LocalDragCandidate(Vec<PathBuf>),
    DrivenDragCandidate(Vec<PathBuf>),
    OleDragFinished(file_beam::OleDragOutcome),
}

struct SharedCore {
    config: AppConfig,
    settings_path: PathBuf,
    pair_host: Option<ActivePairHost>,
    out_links: BTreeMap<String, OutLinkEntry>,
    in_links: BTreeMap<String, InLinkEntry>,
    nearby: BTreeMap<String, NearbyRecord>,
    driving_peer: Option<String>,
    driven_by: Option<(String, u64)>, // (owner_peer_id, route)
    driven_last_input_at: Instant,
    driven_reach: Vec<String>,
    driven_resistance_px: u32,
    driven_owner_dpi: u32,
    driven_frac_x: f32,
    driven_frac_y: f32,
    driven_press_pos: Option<(i32, i32)>,
    driven_press_probed: bool,
    driven_drag_paths: Vec<PathBuf>,
    route_counter: u64,
    seq_counter: u64,
    last_target_peer: Option<String>,
    frac_x: f32,
    frac_y: f32,
    last_clipboard_hash_by_peer: BTreeMap<String, u64>,
    last_hdrop_hash_by_peer: BTreeMap<String, u64>,
    beam_dest_override: Option<PathBuf>,
    glow: Option<(Side, MonitorRect, f32, bool, Instant)>,
    pair_notice: Option<(bool, String, Instant)>,
    logs: VecDeque<String>,
    /// Every IPv4 address each paired laptop advertised, tagged `usbc | wired | wfd | udp_lan`
    /// (from `DirectLinkOffer` + discovery beacons) and used for Type-C > LAN > Wi-Fi failover dialing.
    peer_paths: BTreeMap<String, Vec<(String, String)>>,
    last_link_migration: BTreeMap<String, Instant>,
}

impl SharedCore {
    fn log(&mut self, msg: impl Into<String>) {
        let s = msg.into();
        let (ui, disk) = config::log_stamps();
        let line = format!("{ui} {s}");
        if let Some(dir) = self.settings_path.parent() {
            config::append_disk_log_in(dir, &format!("{disk} {s}"));
        }
        self.logs.push_back(line);
        while self.logs.len() > 160 {
            self.logs.pop_front();
        }
    }

    fn paired_ids(&self) -> Vec<String> {
        self.config.peers.iter().map(|p| p.id.clone()).collect()
    }

    fn connected_reachable_peers(&self, exclude_id: &str) -> Vec<String> {
        self.config
            .peers
            .iter()
            .filter(|p| {
                p.id != exclude_id
                    && p.send_enabled
                    && self
                        .out_links
                        .get(&p.id)
                        .is_some_and(|l| l.accepts)
            })
            .map(|p| p.id.clone())
            .collect()
    }
}

pub fn start_mesh(
    mut initial_config: AppConfig,
    settings_path: PathBuf,
    driver: Arc<dyn InputDriver>,
    capture_rx: Receiver<CapturedEvent>,
    capture_ctl: Arc<CaptureControl>,
    enable_udp_beacon: bool,
) -> Result<MeshHandle, String> {
    let tcp_listener = {
        let mut bound = None;
        let attempts = if initial_config.listen_port > 0 { 15 } else { 1 };
        for i in 0..attempts {
            match TcpListener::bind(("0.0.0.0", initial_config.listen_port)) {
                Ok(l) => {
                    bound = Some(l);
                    break;
                }
                Err(_) if i + 1 < attempts => {
                    thread::sleep(Duration::from_millis(120));
                }
                Err(e) => {
                    return Err(format!(
                        "Could not bind TCP port {}: {e}",
                        initial_config.listen_port
                    ));
                }
            }
        }
        bound.ok_or_else(|| "Could not bind TCP listener".to_string())?
    };
    let bound_port = tcp_listener
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(initial_config.listen_port);
    initial_config.listen_port = bound_port;

    capture_ctl.paused.store(initial_config.paused, Ordering::Relaxed);
    capture_ctl.apply_trigger_config(
        initial_config.shortcut_enabled,
        initial_config.trigger_vk,
        initial_config.trigger_style,
        initial_config.double_tap_ms,
    );

    let lan_ip = config::primary_lan_ipv4();
    let mut init_snap = MeshSnapshot {
        config: initial_config.clone(),
        lan_ip: lan_ip.clone(),
        bound_port,
        local_monitors: driver.monitors(),
        ..Default::default()
    };
    init_snap
        .logs
        .push_back(format!("WinGlide listening on {lan_ip}:{bound_port}"));

    let snapshot = Arc::new(RwLock::new(init_snap));
    let shutdown = Arc::new(AtomicBool::new(false));
    let stopped = Arc::new(AtomicBool::new(false));
    let (cmd_tx, cmd_rx) = mpsc::channel::<MeshCommand>();
    let (ev_tx, ev_rx) = mpsc::channel::<InternalEvent>();

    let mut core = SharedCore {
        config: initial_config,
        settings_path,
        pair_host: None,
        out_links: BTreeMap::new(),
        in_links: BTreeMap::new(),
        nearby: BTreeMap::new(),
        driving_peer: None,
        driven_by: None,
        driven_last_input_at: Instant::now(),
        driven_reach: Vec::new(),
        driven_resistance_px: 120,
        driven_owner_dpi: 96,
        driven_frac_x: 0.0,
        driven_frac_y: 0.0,
        driven_press_pos: None,
        driven_press_probed: false,
        driven_drag_paths: Vec::new(),
        route_counter: 1,
        seq_counter: 0,
        last_target_peer: None,
        frac_x: 0.0,
        frac_y: 0.0,
        last_clipboard_hash_by_peer: BTreeMap::new(),
        last_hdrop_hash_by_peer: BTreeMap::new(),
        beam_dest_override: None,
        glow: None,
        pair_notice: None,
        logs: VecDeque::new(),
        peer_paths: BTreeMap::new(),
        last_link_migration: BTreeMap::new(),
    };
    core.log(format!("WinGlide ready on {lan_ip}:{bound_port}"));
    let shared = Arc::new(Mutex::new(core));

    // 1. Accept incoming TCP connections (both 6-digit pairing & encrypted peer links)
    {
        let shared_acc = Arc::clone(&shared);
        let ev_tx_acc = ev_tx.clone();
        let driver_acc = Arc::clone(&driver);
        let shutdown_acc = Arc::clone(&shutdown);
        thread::Builder::new()
            .name("winglide-tcp-accept".into())
            .spawn(move || {
                for incoming in tcp_listener.incoming() {
                    if shutdown_acc.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(stream) = incoming else {
                        continue;
                    };
                    let _ = stream.set_nodelay(true);
                    let s2 = Arc::clone(&shared_acc);
                    let tx2 = ev_tx_acc.clone();
                    let drv2 = Arc::clone(&driver_acc);
                    thread::spawn(move || handle_incoming_tcp(stream, s2, tx2, drv2));
                }
            })
            .ok();
    }

    // 2. Optional UDP Discovery Beacon & Listener
    if enable_udp_beacon
        && let Ok(udp) = UdpSocket::bind(("0.0.0.0", bound_port))
    {
        let _ = udp.set_broadcast(true);
        let _ = udp.set_read_timeout(Some(Duration::from_millis(500)));
        if let Ok(udp_send) = udp.try_clone() {
            let shared_b = Arc::clone(&shared);
            let shutdown_b = Arc::clone(&shutdown);
            thread::Builder::new()
                .name("winglide-udp-beacon".into())
                .spawn(move || {
                    let mut targets: Vec<Ipv4Addr> = vec![Ipv4Addr::BROADCAST];
                    let mut tick = 0u32;
                    while !shutdown_b.load(Ordering::Relaxed) {
                        // Re-scan interfaces every ~6 s so newly plugged USB-C / Ethernet cables are
                        // announced on their own link-local subnet (169.254.255.255) within seconds.
                        if tick % 3 == 0 {
                            targets = direct_radio::broadcast_targets(
                                &direct_radio::enumerate_local_ifaces(),
                            );
                        }
                        tick = tick.wrapping_add(1);
                        let beacon = {
                            let st = shared_b.lock().unwrap();
                            let active_pair = st
                                .pair_host
                                .as_ref()
                                .filter(|p| !p.consumed && Instant::now() < p.expires_at);
                            DiscoveryBeacon {
                                magic: "winglide-v1".into(),
                                name: st.config.machine_name.clone(),
                                port: bound_port,
                                pair_id: active_pair.map(|p| p.pair_id.clone()),
                                machine_id: Some(st.config.machine_id.clone()),
                            }
                        };
                        if let Ok(bytes) = serde_json::to_vec(&beacon) {
                            for t in &targets {
                                let target = SocketAddr::new(IpAddr::V4(*t), bound_port);
                                let _ = udp_send.send_to(&bytes, target);
                            }
                        }
                        thread::sleep(Duration::from_secs(2));
                    }
                })
                .ok();
        }
        let ev_tx_u = ev_tx.clone();
        let shutdown_u = Arc::clone(&shutdown);
        let my_id_init = shared.lock().unwrap().config.machine_id.clone();
        thread::Builder::new()
            .name("winglide-udp-recv".into())
            .spawn(move || {
                let mut buf = [0u8; 1500];
                while !shutdown_u.load(Ordering::Relaxed) {
                    if let Ok((n, src)) = udp.recv_from(&mut buf)
                        && n <= 1024
                        && let Ok(beacon) = serde_json::from_slice::<DiscoveryBeacon>(&buf[..n])
                        && beacon.magic == "winglide-v1"
                        && beacon.machine_id.as_deref() != Some(my_id_init.as_str())
                    {
                        let _ = ev_tx_u.send(InternalEvent::BeaconSeen {
                            from_ip: src.ip().to_string(),
                            beacon,
                        });
                    }
                }
            })
            .ok();
    }

    // 3. Outbound Peer Dialer Loop (maintains persistent encrypted links to all `send_enabled` peers)
    {
        let shared_d = Arc::clone(&shared);
        let ev_tx_d = ev_tx.clone();
        let driver_d = Arc::clone(&driver);
        let shutdown_d = Arc::clone(&shutdown);
        let dial_set: Arc<Mutex<BTreeMap<String, Instant>>> = Arc::new(Mutex::new(BTreeMap::new()));
        let in_flight: Arc<Mutex<BTreeSet<String>>> = Arc::new(Mutex::new(BTreeSet::new()));
        thread::Builder::new()
            .name("winglide-dialer".into())
            .spawn(move || {
                struct DialFlightGuard {
                    set: Arc<Mutex<BTreeSet<String>>>,
                    peer_id: String,
                }
                impl Drop for DialFlightGuard {
                    fn drop(&mut self) {
                        if let Ok(mut g) = self.set.lock() {
                            g.remove(&self.peer_id);
                        }
                    }
                }
                while !shutdown_d.load(Ordering::Relaxed) {
                    #[allow(clippy::type_complexity)]
                    let to_dial: Vec<(PeerEntry, String, String, u16, Vec<String>, Vec<(String, String)>)> = {
                        let st = shared_d.lock().unwrap();
                        let paired = st.paired_ids();
                        st.config
                            .peers
                            .iter()
                            .filter(|p| {
                                p.send_enabled
                                    && !p.host.is_empty()
                                    && p.port > 0
                                    && !st.out_links.contains_key(&p.id)
                            })
                            .map(|p| {
                                let hosts = dial_host_order(
                                    &p.host,
                                    p.host_pinned,
                                    st.peer_paths.get(&p.id).map(|v| v.as_slice()).unwrap_or(&[]),
                                    st.config.transport_preference,
                                );
                                (
                                    p.clone(),
                                    st.config.machine_id.clone(),
                                    st.config.machine_name.clone(),
                                    bound_port,
                                    paired.clone(),
                                    hosts,
                                )
                            })
                            .collect()
                    };
                    for (peer, my_id, my_name, my_port, paired_ids, hosts) in to_dial {
                        let should_dial = {
                            let mut active = in_flight.lock().unwrap();
                            if active.contains(&peer.id) {
                                false
                            } else {
                                let mut map = dial_set.lock().unwrap();
                                let ok = map
                                    .get(&peer.id)
                                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(1400));
                                if ok {
                                    map.insert(peer.id.clone(), Instant::now());
                                    active.insert(peer.id.clone());
                                }
                                ok
                            }
                        };
                        if should_dial {
                            let tx_c = ev_tx_d.clone();
                            let drv_c = Arc::clone(&driver_d);
                            let sht_c = Arc::clone(&shutdown_d);
                            let fl_c = Arc::clone(&in_flight);
                            let pid_g = peer.id.clone();
                            thread::spawn(move || {
                                let _guard = DialFlightGuard {
                                    set: fl_c,
                                    peer_id: pid_g,
                                };
                                run_outbound_link(
                                    peer, hosts, my_id, my_name, my_port, paired_ids, drv_c, tx_c,
                                    sht_c,
                                )
                            });
                        }
                    }
                    thread::sleep(Duration::from_millis(350));
                }
            })
            .ok();
    }

    // 4. Zero-Sleep Event Doorbell + Main Coordinator Loop
    {
        let (wake_tx, wake_rx) = mpsc::sync_channel::<()>(1);
        let (fast_cmd_tx, fast_cmd_rx) = mpsc::channel::<MeshCommand>();
        let (fast_ev_tx, fast_ev_rx) = mpsc::channel::<InternalEvent>();
        let (fast_cap_tx, fast_cap_rx) = mpsc::channel::<CapturedEvent>();

        {
            let w = wake_tx.clone();
            thread::Builder::new()
                .name("winglide-cmd-wake".into())
                .spawn(move || {
                    while let Ok(m) = cmd_rx.recv() {
                        let is_shut = matches!(m, MeshCommand::Shutdown);
                        if fast_cmd_tx.send(m).is_err() {
                            break;
                        }
                        let _ = w.try_send(());
                        if is_shut {
                            break;
                        }
                    }
                })
                .ok();
        }
        {
            let w = wake_tx.clone();
            let sht = Arc::clone(&shutdown);
            thread::Builder::new()
                .name("winglide-ev-wake".into())
                .spawn(move || {
                    elevate_input_thread_priority();
                    while let Ok(m) = ev_rx.recv() {
                        if fast_ev_tx.send(m).is_err() {
                            break;
                        }
                        let _ = w.try_send(());
                        if sht.load(Ordering::Relaxed) {
                            break;
                        }
                    }
                })
                .ok();
        }
        {
            let w = wake_tx;
            let sht = Arc::clone(&shutdown);
            thread::Builder::new()
                .name("winglide-cap-wake".into())
                .spawn(move || {
                    elevate_input_thread_priority();
                    while let Ok(m) = capture_rx.recv() {
                        if fast_cap_tx.send(m).is_err() {
                            break;
                        }
                        let _ = w.try_send(());
                        if sht.load(Ordering::Relaxed) {
                            break;
                        }
                    }
                })
                .ok();
        }

        let shared_m = Arc::clone(&shared);
        let snap_m = Arc::clone(&snapshot);
        let ctl_m = Arc::clone(&capture_ctl);
        let drv_m = Arc::clone(&driver);
        let sht_m = Arc::clone(&shutdown);
        let stopped_m = Arc::clone(&stopped);
        let ev_tx_m = ev_tx.clone();
        thread::Builder::new()
            .name("winglide-coordinator".into())
            .spawn(move || {
                run_coordinator_loop(
                    shared_m,
                    snap_m,
                    ctl_m,
                    drv_m,
                    fast_cmd_rx,
                    fast_ev_rx,
                    ev_tx_m,
                    fast_cap_rx,
                    wake_rx,
                    bound_port,
                    enable_udp_beacon,
                    sht_m,
                );
                stopped_m.store(true, Ordering::SeqCst);
            })
            .map_err(|e| format!("Failed to spawn coordinator: {e}"))?;
    }

    Ok(MeshHandle {
        cmd_tx,
        snapshot,
        stopped,
    })
}

fn handle_incoming_tcp(
    mut stream: TcpStream,
    shared: Arc<Mutex<SharedCore>>,
    ev_tx: Sender<InternalEvent>,
    driver: Arc<dyn InputDriver>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(4)));
    let peer_ip = stream
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();

    let mut head5 = [0u8; 5];
    if stream.read_exact(&mut head5).is_err() {
        return;
    }

    if &head5 == LINK_MAGIC {
        let mut rest = [0u8; PREAMBLE_LEN - 5];
        if stream.read_exact(&mut rest).is_err() {
            return;
        }
        let mut full = [0u8; PREAMBLE_LEN];
        full[0..5].copy_from_slice(&head5);
        full[5..].copy_from_slice(&rest);
        run_inbound_link(stream, full, peer_ip, shared, ev_tx, driver);
    } else {
        // First 4 bytes are big-endian length of `PairStart`, 5th byte is `head5[4]`.
        let len = u32::from_be_bytes([head5[0], head5[1], head5[2], head5[3]]) as usize;
        if !(2..=2048).contains(&len) {
            return;
        }
        let mut payload = vec![0u8; len];
        payload[0] = head5[4];
        if stream.read_exact(&mut payload[1..]).is_err() {
            return;
        }
        let Ok(first_msg) = serde_json::from_slice::<PairWireMsg>(&payload) else {
            return;
        };
        handle_incoming_pair_exchange(stream, first_msg, peer_ip, shared, ev_tx);
    }
}

fn handle_incoming_pair_exchange(
    mut stream: TcpStream,
    first_msg: PairWireMsg,
    peer_ip: String,
    shared: Arc<Mutex<SharedCore>>,
    ev_tx: Sender<InternalEvent>,
) {
    let arrived_at = Instant::now();
    let PairWireMsg::PairStart {
        pair_id,
        nonce,
        share,
        id,
        name,
        port,
        hw_mac,
    } = first_msg
    else {
        return;
    };

    let (pin, host_ident, side_to_assign) = {
        let mut st = shared.lock().unwrap();
        if st.config.peers.len() >= MAX_PEERS && !st.config.peers.iter().any(|p| p.id == id) {
            let _ = write_pair_msg(
                &mut stream,
                &PairWireMsg::PairAnswer {
                    ok: false,
                    error: "Host peer limit reached".into(),
                    share: String::new(),
                    tag: String::new(),
                    id: String::new(),
                    name: String::new(),
                    port: 0,
                    hw_mac: String::new(),
                },
            );
            return;
        }
        let Some(ph) = st.pair_host.as_mut() else {
            let _ = write_pair_msg(
                &mut stream,
                &PairWireMsg::PairAnswer {
                    ok: false,
                    error: "No active pairing code on host".into(),
                    share: String::new(),
                    tag: String::new(),
                    id: String::new(),
                    name: String::new(),
                    port: 0,
                    hw_mac: String::new(),
                },
            );
            return;
        };
        if ph.consumed || Instant::now() >= ph.expires_at || (!pair_id.is_empty() && pair_id != ph.pair_id) {
            let _ = write_pair_msg(
                &mut stream,
                &PairWireMsg::PairAnswer {
                    ok: false,
                    error: "Pairing code expired or already used".into(),
                    share: String::new(),
                    tag: String::new(),
                    id: String::new(),
                    name: String::new(),
                    port: 0,
                    hw_mac: String::new(),
                },
            );
            return;
        }
        // Single-attempt enforcement per code
        ph.consumed = true;
        let pin = ph.pin.clone();
        let actual_pair_id = ph.pair_id.clone();
        let host_ident = PairIdentity {
            id: st.config.machine_id.clone(),
            name: st.config.machine_name.clone(),
            port: st.config.listen_port,
            hw_mac: String::new(),
        };
        let free_side = st.config.next_free_side();
        drop(st);
        ((pin, actual_pair_id), host_ident, free_side)
    };

    let req_ident = PairIdentity {
        id: id.clone(),
        name: config::truncate_chars(name.trim(), 48),
        port,
        hw_mac: hw_mac.clone(),
    };

    let Ok((pending, masked_b, tag_b)) = crypto::host_answer_start(
        &pin.1,
        &pin.0,
        &nonce,
        &share,
        req_ident,
        &host_ident,
    ) else {
        let _ = ev_tx.send(InternalEvent::PairFailed("Invalid pairing request".into()));
        return;
    };

    // Constant 50 ms pacing to eliminate timing side-channels
    let elapsed = arrived_at.elapsed();
    if elapsed < Duration::from_millis(50) {
        thread::sleep(Duration::from_millis(50) - elapsed);
    }

    if write_pair_msg(
        &mut stream,
        &PairWireMsg::PairAnswer {
            ok: true,
            share: masked_b,
            tag: tag_b,
            id: host_ident.id,
            name: host_ident.name,
            port: host_ident.port,
            hw_mac: String::new(),
            error: String::new(),
        },
    )
    .is_err()
    {
        return;
    }

    let Ok(PairWireMsg::PairConfirm { tag, .. }) = read_pair_msg(&mut stream) else {
        let _ = ev_tx.send(InternalEvent::PairFailed(
            "Peer aborted pairing (check the 6-digit code)".into(),
        ));
        return;
    };

    if let Err(e) = pending.verify_confirm(&tag) {
        let _ = write_pair_msg(
            &mut stream,
            &PairWireMsg::PairDone {
                ok: false,
                tag: String::new(),
                error: e.into(),
            },
        );
        let _ = ev_tx.send(InternalEvent::PairFailed(e.into()));
        return;
    }

    let peer_entry = PeerEntry {
        id: pending.req_ident.id.clone(),
        name: pending.req_ident.name.clone(),
        label: String::new(),
        host: peer_ip,
        host_pinned: false,
        port: pending.req_ident.port,
        token: pending.token.clone(),
        side: side_to_assign,
        source_monitor: None,
        side_set_at: if side_to_assign.is_some() {
            config::unix_now()
        } else {
            0
        },
        side_by: String::new(),
        send_enabled: true,
        allow_drive: true,
        paired_at: config::unix_now(),
        hw_mac,
        paired_with: Vec::new(),
    };

    // Commit peer into `shared` BEFORE sending `PairDone` (matching Beamer WIRE.md rule 5)
    // so an immediate sub-millisecond link dial from the requester authenticates on first try!
    {
        let mut st = shared.lock().unwrap();
        let my_id = st.config.machine_id.clone();
        let mut to_store = peer_entry.clone();
        if to_store.side.is_some() && to_store.side_by.is_empty() {
            to_store.side_by = my_id;
        }
        if let Some(existing) = st.config.peers.iter_mut().find(|p| p.id == to_store.id) {
            let keep_side = existing.side.or(to_store.side);
            *existing = to_store;
            existing.side = keep_side;
        } else {
            st.config.peers.push(to_store);
        }
        st.config.normalize();
        let _ = st.config.save_to(&st.settings_path);
    }

    let _ = write_pair_msg(
        &mut stream,
        &PairWireMsg::PairDone {
            ok: true,
            tag: pending.tag_done_b64,
            error: String::new(),
        },
    );
    let _ = ev_tx.send(InternalEvent::PairCompleted {
        peer: peer_entry,
        as_host: true,
    });
}

fn run_join_pair_client(
    host: String,
    port: u16,
    pin: String,
    pair_id_hint: Option<String>,
    req_ident: PairIdentity,
    free_side: Option<Side>,
    ev_tx: Sender<InternalEvent>,
) {
    let addr_str = format!("{host}:{port}");
    let Ok(sock_addr) = addr_str.parse::<SocketAddr>().or_else(|_| {
        use std::net::ToSocketAddrs;
        addr_str
            .to_socket_addrs()
            .ok()
            .and_then(|mut it| it.next())
            .ok_or(())
    }) else {
        let _ = ev_tx.send(InternalEvent::PairFailed(format!(
            "Invalid address: {host}:{port}"
        )));
        return;
    };

    let Ok(mut stream) = TcpStream::connect_timeout(&sock_addr, Duration::from_secs(3)) else {
        let _ = ev_tx.send(InternalEvent::PairFailed(format!(
            "Could not reach {host}:{port} — check LAN / Windows Firewall"
        )));
        return;
    };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    // Note: when joining by manual IP without UDP beacon, `pair_id_hint` is derived from PIN
    // only if beacon wasn't heard? Wait: EKE mask uses `pair_id`! So if `pair_id_hint` is empty,
    // let's make `pair_id` deterministic `"direct"` when empty OR even better: let's have `pair_id`
    // in EKE mask be `"winglide-pair"` so manual IP + 6-digit PIN works even across VLANs/VPNs
    // where UDP broadcast is blocked!
    let pair_id = pair_id_hint.unwrap_or_default();
    let (client, nonce_b64, share_b64) =
        PairClientState::start(pair_id.clone(), pin, req_ident.clone());

    if write_pair_msg(
        &mut stream,
        &PairWireMsg::PairStart {
            pair_id: pair_id.clone(),
            nonce: nonce_b64,
            share: share_b64,
            id: req_ident.id,
            name: req_ident.name,
            port: req_ident.port,
            hw_mac: req_ident.hw_mac,
        },
    )
    .is_err()
    {
        let _ = ev_tx.send(InternalEvent::PairFailed("Connection closed during pairing".into()));
        return;
    }

    let Ok(PairWireMsg::PairAnswer {
        ok,
        share,
        tag,
        id,
        name,
        port: host_port,
        hw_mac,
        error,
    }) = read_pair_msg(&mut stream)
    else {
        let _ = ev_tx.send(InternalEvent::PairFailed("No pairing response from host".into()));
        return;
    };

    if !ok {
        let _ = ev_tx.send(InternalEvent::PairFailed(if error.is_empty() {
            "Host refused pairing".into()
        } else {
            error
        }));
        return;
    }

    let host_ident = PairIdentity {
        id: id.clone(),
        name: config::truncate_chars(name.trim(), 48),
        port: host_port,
        hw_mac: hw_mac.clone(),
    };

    let verified = match client.verify_answer(&share, &tag, host_ident) {
        Ok(v) => v,
        Err(e) => {
            let _ = write_pair_msg(
                &mut stream,
                &PairWireMsg::PairConfirm {
                    pair_id,
                    tag: String::new(),
                },
            );
            let _ = ev_tx.send(InternalEvent::PairFailed(e.into()));
            return;
        }
    };

    if write_pair_msg(
        &mut stream,
        &PairWireMsg::PairConfirm {
            pair_id,
            tag: verified.tag_a_b64.clone(),
        },
    )
    .is_err()
    {
        let _ = ev_tx.send(InternalEvent::PairFailed("Lost connection confirming pair".into()));
        return;
    }

    match read_pair_msg(&mut stream) {
        Ok(PairWireMsg::PairDone { ok: true, tag, .. }) => {
            if let Err(e) = verified.verify_done(&tag) {
                let _ = ev_tx.send(InternalEvent::PairFailed(e.into()));
                return;
            }
            let peer = PeerEntry {
                id: verified.host_ident.id,
                name: verified.host_ident.name,
                label: String::new(),
                host,
                host_pinned: false,
                port: if verified.host_ident.port > 0 {
                    verified.host_ident.port
                } else {
                    port
                },
                token: verified.token,
                side: free_side,
                source_monitor: None,
                side_set_at: if free_side.is_some() {
                    config::unix_now()
                } else {
                    0
                },
                side_by: String::new(),
                send_enabled: true,
                allow_drive: true,
                paired_at: config::unix_now(),
                hw_mac,
                paired_with: Vec::new(),
            };
            let _ = ev_tx.send(InternalEvent::PairCompleted {
                peer,
                as_host: false,
            });
        }
        Ok(PairWireMsg::PairDone { error, .. }) => {
            let _ = ev_tx.send(InternalEvent::PairFailed(if error.is_empty() {
                "Host rejected pairing confirmation".into()
            } else {
                error
            }));
        }
        _ => {
            let _ = ev_tx.send(InternalEvent::PairFailed(
                "Did not receive final pairing receipt".into(),
            ));
        }
    }
}

fn run_inbound_link(
    mut stream: TcpStream,
    raw_pre: [u8; PREAMBLE_LEN],
    peer_ip: String,
    shared: Arc<Mutex<SharedCore>>,
    ev_tx: Sender<InternalEvent>,
    driver: Arc<dyn InputDriver>,
) {
    let Ok(init_pre) = Preamble::decode(&raw_pre) else {
        return;
    };
    let matched = {
        let st = shared.lock().unwrap();
        let peer = st
            .config
            .peers
            .iter()
            .find(|p| crypto::constant_time_eq(&crypto::key_id_from_token(&p.token), &init_pre.key_id))
            .cloned();
        peer.map(|p| {
            (
                p,
                st.config.machine_id.clone(),
                st.config.machine_name.clone(),
                st.paired_ids(),
            )
        })
    };
    let Some((peer, my_id, my_name, paired_ids)) = matched else {
        return;
    };

    let sec_r = crypto::random_bytes::<32>();
    let mut prefix_r = crypto::random_bytes::<8>();
    while prefix_r == init_pre.nonce_prefix {
        prefix_r = crypto::random_bytes::<8>();
    }
    let resp_pre = Preamble {
        nonce_prefix: prefix_r,
        key_id: init_pre.key_id,
        pub_share: x25519(sec_r, X25519_BASEPOINT_BYTES),
    };
    if stream.write_all(&resp_pre.encode()).is_err() {
        return;
    }

    let Ok((mut sealer, mut opener)) =
        crypto::derive_link_ciphers(&peer.token, sec_r, &init_pre, &resp_pre, false)
    else {
        return;
    };

    let Ok(WireMsg::Hello {
        version,
        id,
        name,
        port,
        paired_ids: remote_paired,
        proto_caps: remote_caps,
        ..
    }) = read_encrypted_msg(&mut stream, &mut opener, 8192)
    else {
        return;
    };
    if version != LINK_VERSION || id != peer.id {
        let _ = write_encrypted_msg(
            &mut stream,
            &mut sealer,
            &WireMsg::Welcome {
                version: LINK_VERSION,
                id: my_id,
                name: my_name,
                accepts: false,
                monitors: Vec::new(),
                paired_ids: Vec::new(),
                error: Some("wrong_id".into()),
                proto_caps: PROTO_CAPS_V050
                    | PROTO_CAPS_NO_SPEAKER_ECHO
                    | PROTO_CAPS_V060
                    | PROTO_CAPS_V070
                    | PROTO_CAPS_V090_WEBCAM
                    | PROTO_CAPS_V010_SPEAKER
                    | PROTO_CAPS_V0107_SPEAKER_KEYS,
            },
        );
        return;
    }

    let welcome = WireMsg::Welcome {
        version: LINK_VERSION,
        id: my_id,
        name: my_name,
        accepts: peer.allow_drive,
        monitors: driver.monitors(),
        paired_ids,
        error: None,
        proto_caps: PROTO_CAPS_V050
            | PROTO_CAPS_NO_SPEAKER_ECHO
            | PROTO_CAPS_V060
            | PROTO_CAPS_V070
            | PROTO_CAPS_V090_WEBCAM
            | PROTO_CAPS_V010_SPEAKER
            | PROTO_CAPS_V0107_SPEAKER_KEYS,
    };
    if write_encrypted_msg(&mut stream, &mut sealer, &welcome).is_err() {
        return;
    }

    let _ = stream.set_read_timeout(Some(Duration::from_millis(3500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(2000)));
    let Ok(mut write_stream) = stream.try_clone() else {
        return;
    };

    static NEXT_IN_CONN_ID: AtomicU64 = AtomicU64::new(1);
    let conn_id = NEXT_IN_CONN_ID.fetch_add(1, Ordering::Relaxed);
    let (out_tx, out_rx) = mpsc::channel::<WireMsg>();
    let _ = ev_tx.send(InternalEvent::InLinkUp {
        conn_id,
        peer_id: peer.id.clone(),
        name,
        host_ip: peer_ip,
        port,
        paired_ids: remote_paired,
        peer_caps: remote_caps,
        tx: out_tx.clone(),
    });

    let writer = thread::spawn(move || {
        elevate_input_thread_priority();
        let mut plain_buf = Vec::with_capacity(2048);
        while let Ok(msg) = out_rx.recv() {
            if write_encrypted_msg_reuse(&mut write_stream, &mut sealer, &msg, &mut plain_buf)
                .is_err()
            {
                break;
            }
            if matches!(msg, WireMsg::CameraFrame { .. }) {
                CAM_FRAME_GATE.written(monotonic_ms());
            }
        }
    });

    elevate_input_thread_priority();
    let mut read_buf = Vec::with_capacity(2048);
    loop {
        match read_encrypted_msg_reuse(&mut stream, &mut opener, MAX_CLIPBOARD_FRAME, &mut read_buf)
        {
            Ok(WireMsg::Ping { probe_id, sent_us }) => {
                let _ = out_tx.send(WireMsg::Pong { probe_id, sent_us });
            }
            Ok(msg) => {
                let _ = ev_tx.send(InternalEvent::InLinkMsg {
                    peer_id: peer.id.clone(),
                    msg,
                });
            }
            Err(_) => break,
        }
    }

    let _ = ev_tx.send(InternalEvent::InLinkDown {
        conn_id,
        peer_id: peer.id,
    });
    drop(out_tx);
    let _ = writer.join();
}

/// Ordered TCP dial targets for a paired laptop following strict priority
/// (**USB-C > Ethernet LAN > Wi-Fi Direct > Wi-Fi**) or the user's preferred tier first.
fn dial_host_order(
    primary_host: &str,
    pinned: bool,
    advertised: &[(String, String)],
    pref: crate::config::TransportPreference,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let push = |ip: &str, tag: &str, out: &mut Vec<(String, String)>| {
        if !ip.is_empty() && ip != "127.0.0.1" && !out.iter().any(|(x, _)| x == ip) {
            out.push((ip.to_string(), tag.to_string()));
        }
    };
    let primary_tag = advertised
        .iter()
        .find(|(ip, _)| ip == primary_host)
        .map(|(_, t)| t.as_str())
        .unwrap_or("udp_lan");
    if pinned {
        push(primary_host, primary_tag, &mut out);
    }
    let mut all: Vec<(String, String)> = advertised.to_vec();
    if !primary_host.is_empty() && !all.iter().any(|(ip, _)| ip == primary_host) {
        all.push((primary_host.to_string(), primary_tag.to_string()));
    }
    all.sort_by_key(|(ip, t)| {
        (
            DirectPathKind::from_tag(t).effective_rank(pref),
            if ip == primary_host { 0u8 } else { 1u8 },
        )
    });
    for (ip, tag) in all {
        push(&ip, &tag, &mut out);
    }
    out.truncate(6);
    out
}

/// Happy-Eyeballs multi-path TCP connect: races every candidate in parallel, then keeps the
/// highest-priority path that answered within a short grace window (USB-C > LAN > Wi-Fi).
fn connect_best_path(
    hosts: &[(String, String)],
    port: u16,
    timeout: Duration,
) -> Option<(TcpStream, String, String)> {
    use std::net::ToSocketAddrs;
    let (tx, rx) = mpsc::channel::<(usize, TcpStream)>();
    let mut launched = 0usize;
    for (idx, (host, _)) in hosts.iter().enumerate() {
        let addr_str = format!("{host}:{port}");
        let Some(sa) = addr_str.parse::<SocketAddr>().ok().or_else(|| {
            addr_str.to_socket_addrs().ok().and_then(|mut it| it.next())
        }) else {
            continue;
        };
        launched += 1;
        let tx = tx.clone();
        thread::spawn(move || {
            if let Ok(s) = TcpStream::connect_timeout(&sa, timeout) {
                let _ = tx.send((idx, s));
            }
        });
    }
    drop(tx);
    if launched == 0 {
        return None;
    }
    let deadline = Instant::now() + timeout + Duration::from_millis(50);
    let mut best: Option<(usize, TcpStream)> = None;
    let mut grace_until: Option<Instant> = None;
    loop {
        let limit = grace_until.unwrap_or(deadline).min(deadline);
        let now = Instant::now();
        if now >= limit {
            break;
        }
        match rx.recv_timeout(limit - now) {
            Ok((idx, s)) => {
                if best.as_ref().is_none_or(|(b, _)| idx < *b) {
                    best = Some((idx, s));
                }
                if best.as_ref().is_some_and(|(b, _)| *b == 0) {
                    break;
                }
                grace_until.get_or_insert_with(|| Instant::now() + Duration::from_millis(160));
            }
            Err(_) => break,
        }
    }
    best.map(|(idx, s)| (s, hosts[idx].0.clone(), hosts[idx].1.clone()))
}

#[allow(clippy::too_many_arguments)]
fn run_outbound_link(
    peer: PeerEntry,
    hosts: Vec<(String, String)>,
    my_id: String,
    my_name: String,
    my_port: u16,
    paired_ids: Vec<String>,
    driver: Arc<dyn InputDriver>,
    ev_tx: Sender<InternalEvent>,
    shutdown: Arc<AtomicBool>,
) {
    let hosts = if hosts.is_empty() {
        vec![(peer.host.clone(), "udp_lan".to_string())]
    } else {
        hosts
    };
    let Some((mut stream, via_ip, via_tag)) =
        connect_best_path(&hosts, peer.port, Duration::from_millis(1100))
    else {
        let _ = ev_tx.send(InternalEvent::OutLinkDown {
            conn_id: None,
            peer_id: peer.id,
            reason: "Offline / unreachable".into(),
        });
        return;
    };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    let sec_i = crypto::random_bytes::<32>();
    let init_pre = Preamble {
        nonce_prefix: crypto::random_bytes::<8>(),
        key_id: crypto::key_id_from_token(&peer.token),
        pub_share: x25519(sec_i, X25519_BASEPOINT_BYTES),
    };
    if stream.write_all(&init_pre.encode()).is_err() {
        let _ = ev_tx.send(InternalEvent::OutLinkDown {
            conn_id: None,
            peer_id: peer.id,
            reason: "Handshake send failed".into(),
        });
        return;
    }

    let mut raw_resp = [0u8; PREAMBLE_LEN];
    if stream.read_exact(&mut raw_resp).is_err() {
        let _ = ev_tx.send(InternalEvent::OutLinkDown {
            conn_id: None,
            peer_id: peer.id,
            reason: "Peer closed handshake (re-pair if removed)".into(),
        });
        return;
    }
    let Ok(resp_pre) = Preamble::decode(&raw_resp) else {
        let _ = ev_tx.send(InternalEvent::OutLinkDown {
            conn_id: None,
            peer_id: peer.id,
            reason: "Protocol mismatch".into(),
        });
        return;
    };
    if resp_pre.key_id != init_pre.key_id {
        let _ = ev_tx.send(InternalEvent::OutLinkDown {
            conn_id: None,
            peer_id: peer.id,
            reason: "Key ID mismatch".into(),
        });
        return;
    }

    let Ok((mut sealer, mut opener)) =
        crypto::derive_link_ciphers(&peer.token, sec_i, &init_pre, &resp_pre, true)
    else {
        return;
    };

    let hello = WireMsg::Hello {
        version: LINK_VERSION,
        id: my_id.clone(),
        name: my_name,
        port: my_port,
        hw_mac: String::new(),
        monitors: driver.monitors(),
        paired_ids: paired_ids.clone(),
        proto_caps: PROTO_CAPS_V050
            | PROTO_CAPS_NO_SPEAKER_ECHO
            | PROTO_CAPS_V060
            | PROTO_CAPS_V070
            | PROTO_CAPS_V090_WEBCAM
            | PROTO_CAPS_V010_SPEAKER
            | PROTO_CAPS_V0107_SPEAKER_KEYS,
    };
    if write_encrypted_msg(&mut stream, &mut sealer, &hello).is_err() {
        return;
    }

    let Ok(WireMsg::Welcome {
        version,
        id,
        name,
        accepts,
        monitors,
        paired_ids: remote_paired,
        error,
        proto_caps: remote_caps,
    }) = read_encrypted_msg(&mut stream, &mut opener, 8192)
    else {
        let _ = ev_tx.send(InternalEvent::OutLinkDown {
            conn_id: None,
            peer_id: peer.id,
            reason: "Authentication failed".into(),
        });
        return;
    };

    if let Some(err) = error {
        let _ = ev_tx.send(InternalEvent::OutLinkDown {
            conn_id: None,
            peer_id: peer.id,
            reason: format!("Refused: {err}"),
        });
        return;
    }
    if version != LINK_VERSION || id != peer.id {
        let _ = ev_tx.send(InternalEvent::OutLinkDown {
            conn_id: None,
            peer_id: peer.id,
            reason: "Unexpected machine ID".into(),
        });
        return;
    }

    let _ = stream.set_read_timeout(Some(Duration::from_millis(3500)));
    let Ok(mut write_stream) = stream.try_clone() else {
        return;
    };

    let (out_tx, out_rx) = mpsc::channel::<WireMsg>();
    if let Some(side) = peer.side {
        let _ = out_tx.send(WireMsg::Arrangement {
            side_facing_you: Some(side),
            set_at: peer.side_set_at,
            by: if peer.side_by.is_empty() {
                my_id.clone()
            } else {
                peer.side_by.clone()
            },
            paired_ids,
        });
    }

    static NEXT_OUT_CONN_ID: AtomicU64 = AtomicU64::new(1);
    let conn_id = NEXT_OUT_CONN_ID.fetch_add(1, Ordering::Relaxed);
    let _ = ev_tx.send(InternalEvent::OutLinkUp {
        conn_id,
        peer_id: peer.id.clone(),
        name,
        accepts,
        monitors,
        paired_ids: remote_paired,
        peer_caps: remote_caps,
        tx: out_tx.clone(),
        via_ip,
        via_tag,
        ctl: stream.try_clone().ok(),
    });

    // Heartbeat & RTT probe thread (every 900 ms)
    let hb_tx = out_tx.clone();
    let sht_hb = Arc::clone(&shutdown);
    thread::spawn(move || {
        let mut probe_id = 1u64;
        while !sht_hb.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(900));
            let now_us = monotonic_ms() * 1000;
            if hb_tx
                .send(WireMsg::Ping {
                    probe_id,
                    sent_us: now_us,
                })
                .is_err()
            {
                break;
            }
            probe_id += 1;
        }
    });

    let writer = thread::spawn(move || {
        elevate_input_thread_priority();
        let mut plain_buf = Vec::with_capacity(2048);
        while let Ok(msg) = out_rx.recv() {
            if write_encrypted_msg_reuse(&mut write_stream, &mut sealer, &msg, &mut plain_buf)
                .is_err()
            {
                break;
            }
            if matches!(msg, WireMsg::CameraFrame { .. }) {
                CAM_FRAME_GATE.written(monotonic_ms());
            }
        }
    });

    elevate_input_thread_priority();
    let mut read_buf = Vec::with_capacity(2048);
    while !shutdown.load(Ordering::Relaxed) {
        match read_encrypted_msg_reuse(&mut stream, &mut opener, MAX_CLIPBOARD_FRAME, &mut read_buf)
        {
            Ok(msg) => {
                let _ = ev_tx.send(InternalEvent::OutLinkMsg {
                    peer_id: peer.id.clone(),
                    msg,
                });
            }
            Err(_) => break,
        }
    }

    let _ = ev_tx.send(InternalEvent::OutLinkDown {
        conn_id: Some(conn_id),
        peer_id: peer.id,
        reason: "Disconnected".into(),
    });
    drop(out_tx);
    let _ = writer.join();
}

#[allow(clippy::too_many_arguments)]
fn run_coordinator_loop(
    shared: Arc<Mutex<SharedCore>>,
    snapshot: Arc<RwLock<MeshSnapshot>>,
    capture_ctl: Arc<CaptureControl>,
    driver: Arc<dyn InputDriver>,
    cmd_rx: Receiver<MeshCommand>,
    ev_rx: Receiver<InternalEvent>,
    ev_tx: Sender<InternalEvent>,
    capture_rx: Receiver<CapturedEvent>,
    wake_rx: Receiver<()>,
    bound_port: u16,
    enable_live_io: bool,
    shutdown: Arc<AtomicBool>,
) {
    elevate_input_thread_priority();

    let mut local_edge = EdgeEngine::new(120);
    let mut driven_edge = EdgeEngine::new(120);
    let mut cached_monitors = driver.monitors();
    let mut last_mon_refresh = Instant::now();
    let mut last_snap_sync = Instant::now();
    let mut last_ack_sent = Instant::now();
    let mut highest_in_seq: u64 = 0;

    let clipboard_worker = ClipboardWorker::spawn();
    let mut audio_inventory = AudioInventory::default();
    let mut local_audio_diag: Vec<String> = Vec::new();
    let mut local_self_test = String::new();
    if enable_live_io {
        let tx_inv = ev_tx.clone();
        let sht_inv = Arc::clone(&shutdown);
        let shared_inv = Arc::clone(&shared);
        thread::Builder::new()
            .name("winglide-audio-probe".into())
            .spawn(move || {
                let mut prev: Option<AudioInventory> = None;
                let mut prev_diag: Vec<String> = Vec::new();
                while !sht_inv.load(Ordering::Relaxed) {
                    let peer_nm = shared_inv
                        .lock()
                        .ok()
                        .and_then(|st| st.config.peers.first().map(|p| p.display_name().to_string()));
                    let inv = audio_bridge::probe_audio_inventory_for_peer(peer_nm.as_deref());
                    let diag_lines = audio_bridge::collect_audio_endpoint_diagnostics();
                    if prev.as_ref() != Some(&inv) || prev_diag != diag_lines {
                        prev = Some(inv.clone());
                        prev_diag = diag_lines.clone();
                        let _ = tx_inv.send(InternalEvent::AudioActionCompleted {
                            inv: Some(inv),
                            diag_lines,
                            self_test: None,
                            log_msg: None,
                        });
                    }
                    thread::sleep(Duration::from_millis(2500));
                }
            })
            .ok();

        let tx_cam_inv = ev_tx.clone();
        let sht_cam_inv = Arc::clone(&shutdown);
        thread::Builder::new()
            .name("winglide-cam-probe".into())
            .spawn(move || {
                let mut prev: Option<CameraInventory> = None;
                while !sht_cam_inv.load(Ordering::Relaxed) {
                    let inv = cam_bridge::enumerate_cameras();
                    if prev.as_ref() != Some(&inv) {
                        prev = Some(inv.clone());
                        let _ = tx_cam_inv.send(InternalEvent::CameraInventoryReady(inv));
                    }
                    thread::sleep(Duration::from_secs(5));
                }
            })
            .ok();
    }

    // Zero-jitter `DSCP EF` (`AC_VO` Hardware Voice Queue) Encrypted Direct UDP Fast-Lane
    let desired_fast_port = if bound_port > 0 && enable_live_io {
        bound_port.saturating_add(1)
    } else {
        0
    };
    let mut fast_udp: Option<UdpSocket> = None;
    if desired_fast_port > 0 {
        for _ in 0..25 {
            match UdpSocket::bind(("0.0.0.0", desired_fast_port)) {
                Ok(s) => {
                    fast_udp = Some(s);
                    break;
                }
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        }
    }
    if fast_udp.is_none() {
        fast_udp = UdpSocket::bind(("0.0.0.0", 0)).ok();
    }
    #[cfg(windows)]
    if let Some(ref sock) = fast_udp {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation};
        unsafe {
            SetHandleInformation(sock.as_raw_socket() as HANDLE, HANDLE_FLAG_INHERIT, 0);
        }
    }
    let fast_udp_port = fast_udp
        .as_ref()
        .and_then(|s| s.local_addr().ok())
        .map(|a| a.port())
        .unwrap_or(0);
    if let Some(ref sock) = fast_udp {
        direct_radio::configure_realtime_udp_socket(sock);
        if let Ok(rx_sock) = sock.try_clone() {
            let _ = rx_sock.set_read_timeout(Some(Duration::from_millis(400)));
            let tx_fast = ev_tx.clone();
            let sht_fast = Arc::clone(&shutdown);
            thread::Builder::new()
                .name("winglide-udp-fast".into())
                .spawn(move || {
                    elevate_input_thread_priority();
                    let mut buf = [0u8; 2048];
                    while !sht_fast.load(Ordering::Relaxed) {
                        if let Ok((n, src)) = rx_sock.recv_from(&mut buf)
                            && (48..=2000).contains(&n)
                            && &buf[0..4] == UDP_FAST_MAGIC
                        {
                            let _ = tx_fast.send(InternalEvent::UdpFastPacket {
                                src,
                                data: buf[..n].to_vec(),
                            });
                        }
                    }
                })
                .ok();
        }
    }

    // Background WinRT Continuity Radio Manager (BLE Proximity + Concurrent Wi-Fi Direct P2P)
    let (wfd_assoc_tx, wfd_assoc_rx) = mpsc::channel::<(String, bool)>();
    if enable_live_io {
        let shared_r = Arc::clone(&shared);
        let tx_r = ev_tx.clone();
        let sht_r = Arc::clone(&shutdown);
        let lan_ip_r = config::primary_lan_ipv4();
        thread::Builder::new()
            .name("winglide-radios".into())
            .spawn(move || {
                let mut current_sig: Option<(bool, bool, bool, String)> = None;
                let mut radios = ContinuityRadios::start_disabled();
                let mut last_ips: Vec<String> = Vec::new();
                let mut last_remotes: Vec<(String, String)> = Vec::new();
                let mut last_status = String::new();
                let mut last_allowed: Vec<String> = Vec::new();
                let mut last_wfd_attempt: BTreeMap<String, Instant> = BTreeMap::new();

                while !sht_r.load(Ordering::Relaxed) {
                    let (want_ble, want_wfd, pair_active, mid, mname, peer_names) = {
                        let st = shared_r.lock().unwrap();
                        let pa = st
                            .pair_host
                            .as_ref()
                            .is_some_and(|p| !p.consumed && Instant::now() < p.expires_at);
                        let names: Vec<String> = st
                            .config
                            .peers
                            .iter()
                            .flat_map(|p| {
                                let mut v = Vec::new();
                                if !p.name.trim().is_empty() {
                                    v.push(p.name.trim().to_string());
                                }
                                let dn = p.display_name().trim();
                                if !dn.is_empty() && !v.iter().any(|x| x.eq_ignore_ascii_case(dn)) {
                                    v.push(dn.to_string());
                                }
                                v
                            })
                            .collect();
                        (
                            st.config.ble_discovery,
                            st.config.auto_direct_link,
                            pa,
                            st.config.machine_id.clone(),
                            st.config.machine_name.clone(),
                            names,
                        )
                    };
                    let sig = (want_ble, want_wfd, pair_active, mname.clone());
                    if current_sig.as_ref() != Some(&sig) {
                        drop(radios);
                        let tx_ble = tx_r.clone();
                        radios = ContinuityRadios::start_live(
                            want_ble,
                            want_wfd,
                            &mid,
                            &mname,
                            &lan_ip_r,
                            bound_port,
                            pair_active,
                            peer_names.clone(),
                            move |sighting| {
                                let _ = tx_ble.send(InternalEvent::BleSighting(sighting));
                            },
                        );
                        last_allowed = peer_names;
                        last_ips = radios.wfd_extra_ips();
                        last_remotes = radios.wfd_remote_ips();
                        last_status = radios.wfd_status_text();
                        let _ = tx_r.send(InternalEvent::RadiosState {
                            ble: radios.ble_active,
                            wfd: radios.wfd_active,
                            ssid: radios.wfd_ssid.clone(),
                            wfd_ips: last_ips.clone(),
                            wfd_remotes: last_remotes.clone(),
                            wfd_status: last_status.clone(),
                        });
                        current_sig = Some(sig);
                    } else {
                        if peer_names != last_allowed {
                            radios.set_allowed_peers(peer_names.clone());
                            last_allowed = peer_names;
                        }
                        let fresh_ips = radios.wfd_extra_ips();
                        let fresh_remotes = radios.wfd_remote_ips();
                        let fresh_status = radios.wfd_status_text();
                        if fresh_ips != last_ips
                            || fresh_remotes != last_remotes
                            || fresh_status != last_status
                        {
                            last_ips = fresh_ips.clone();
                            last_remotes = fresh_remotes.clone();
                            last_status = fresh_status.clone();
                            let _ = tx_r.send(InternalEvent::RadiosState {
                                ble: radios.ble_active,
                                wfd: radios.wfd_active,
                                ssid: radios.wfd_ssid.clone(),
                                wfd_ips: fresh_ips,
                                wfd_remotes: fresh_remotes,
                                wfd_status: fresh_status,
                            });
                        }
                    }

                    while let Ok((peer_name, force)) = wfd_assoc_rx.try_recv() {
                        if peer_name.is_empty() {
                            continue;
                        }
                        let due = force
                            || last_wfd_attempt
                                .get(&peer_name)
                                .is_none_or(|at| at.elapsed() >= Duration::from_secs(25));
                        if due {
                            last_wfd_attempt.insert(peer_name.clone(), Instant::now());
                            radios.try_associate_peer_wfd(&peer_name);
                        }
                    }

                    thread::sleep(Duration::from_millis(900));
                }
            })
            .ok();
    }

    let qpc_origin = Instant::now();
    let mut ble_radio_active = false;
    let mut wfd_radio_active = false;
    let mut wfd_ssid = String::new();
    let mut wfd_status_text = String::new();
    let mut wfd_ips: Vec<String> = Vec::new();
    let mut udp_sessions: BTreeMap<String, UdpPeerSession> = BTreeMap::new();
    let mut fast_wire_scratch = Vec::with_capacity(256);
    let mut fast_inner_scratch = Vec::with_capacity(256);
    let mut fast_pkt_scratch = Vec::with_capacity(512);
    let mut last_fast_probe = Instant::now() - Duration::from_secs(2);

    let mut mic_tx: Option<MicCaptureStream> = None;
    let mut active_mic_source = String::new();
    let mut mic_rx: Option<(MicPlayoutStream, String, Instant)> = None;
    let mut mic_rx_last_attempt: Option<(String, Instant)> = None;
    let mut mic_echo_guard_logged: BTreeMap<String, bool> = BTreeMap::new();
    // Windows' default mic while a peer's mic plays into the WinGlide mic (see `mic_default`),
    // resumed with the mics saved before a crash or reload.
    let mut mic_policy = MicDefaultPolicy::resume(
        shared.lock().unwrap().config.saved_default_mics.clone(),
        monotonic_ms(),
    );
    let mut mic_stop_grace = StopGrace::default();
    let mut mic_tx_retry_at = Instant::now();
    let mut mic_tx_error = String::new();

    // A speaker muted for a share and never unmuted (crash, kill, update, Windows shutting down
    // mid-share): undone here, before any share can start and mute again.
    let mesh_dir = shared.lock().unwrap().settings_path.parent().map(|p| p.to_path_buf());
    if let Some(dir) = mesh_dir
        && let Some(msg) = audio_bridge::recover_speaker_left_muted(&dir)
    {
        shared.lock().unwrap().log(msg);
    }

    // 48 kHz Stereo Shared Speaker state (WASAPI Process Loopback -> Attached Physical Speaker)
    let mut speaker_tx: Option<SpeakerLoopbackStream> = None;
    let mut speaker_tx_last_try = Instant::now() - Duration::from_secs(10);
    let mut speaker_tx_peer_lost_at: Option<Instant> = None;
    let mut speaker_rx: Option<(SpeakerPlayoutStream, String, Instant)> = None;
    let mut speaker_rx_last_attempt: Option<(String, Instant)> = None;
    // Shared speaker opens/closes run on worker threads so WASAPI latency never stalls mouse/LAN.
    let mut speaker_rx_starting = false;
    let mut speaker_rx_wanted = false;
    let mut speaker_error = String::new();

    // On-Demand Native Windows 11 Shared Webcam state
    let mut camera_inventory = CameraInventory::default();
    let mut cam_tx: Option<CamCaptureStream> = None;
    let mut active_cam_source = String::new();
    let cam_latest_tx: Arc<Mutex<Option<(u32, u16, u16, Vec<u8>)>>> = Arc::new(Mutex::new(None));
    let mut cam_remote_demand: Option<(String, Instant)> = None;
    let cam_vcam: Arc<Mutex<Option<(String, VirtualCameraSession)>>> = Arc::new(Mutex::new(None));
    let cam_rx_last_at: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
    let mut cam_rx_in_demand = false;
    let mut cam_last_demand_poll = Instant::now() - Duration::from_secs(1);
    let mut cam_last_demand_sent = Instant::now() - Duration::from_secs(2);
    let mut cam_vcam_last_try = Instant::now() - Duration::from_secs(10);
    let mut cam_tx_last_try = Instant::now() - Duration::from_secs(10);
    // Camera opens and closes run on worker threads so they never stall input (audit 12 Dec 2026).
    let mut cam_vcam_starting = false;
    let mut cam_tx_starting = false;
    let mut cam_tx_wanted = false;
    let mut cam_error = String::new();
    let cam_rx_slot: Arc<(Mutex<Option<Vec<u8>>>, std::sync::Condvar)> =
        Arc::new((Mutex::new(None), std::sync::Condvar::new()));
    if enable_live_io {
        let slot_rx = Arc::clone(&cam_rx_slot);
        let vcam_rx = Arc::clone(&cam_vcam);
        let rx_at = Arc::clone(&cam_rx_last_at);
        let sht_rx = Arc::clone(&shutdown);
        thread::Builder::new()
            .name("winglide-cam-rx".into())
            .spawn(move || {
                let (lock, cvar) = &*slot_rx;
                let mut nv12 = vec![0u8; cam_bridge::NV12_BYTES];
                while !sht_rx.load(Ordering::Relaxed) {
                    let jpeg_opt = {
                        let mut g = lock.lock().unwrap();
                        if g.is_none() {
                            let (g2, _) = cvar.wait_timeout(g, Duration::from_millis(250)).unwrap();
                            g = g2;
                        }
                        g.take()
                    };
                    // Decode first, without the session lock: the coordinator takes that lock on
                    // its loop, and a 720p decode under it stalled mouse and keyboard input.
                    if let Some(jpeg) = jpeg_opt
                        && cam_bridge::decode_jpeg_to_nv12(&jpeg, &mut nv12)
                        && let Ok(mut vc) = vcam_rx.lock()
                        && let Some((_, sess)) = vc.as_mut()
                    {
                        sess.publish_nv12(&nv12);
                        rx_at.store(monotonic_ms(), Ordering::Relaxed);
                    }
                }
            })
            .ok();
    }
    let mut beam_rx_hub = BeamReceiverHub::default();
    let mut beam_id_counter: u64 = 1;
    let mut active_beam: Option<TransferProgressView> = None;
    let mut recent_transfers: VecDeque<CompletedTransferView> = VecDeque::new();
    let mut edge_drop_portal: Option<EdgeDropPortal> = None;
    let mut local_drag_paths: Vec<PathBuf> = Vec::new();
    let mut local_press_pos: Option<(i32, i32)> = None;
    let mut local_press_probed_sync = false;
    let mut tx_live_drag: Option<(String, u64, Arc<AtomicBool>, Vec<PathBuf>)> = None;
    let mut rx_live_drag: Option<(LiveDragGhost, Option<Instant>, Instant)> = None;
    let mut rx_ole_drag: Option<file_beam::OleLiveDragSession> = None;
    let mut peer_diags: BTreeMap<String, PeerDiagReport> = BTreeMap::new();
    let mut last_diag_broadcast = Instant::now() - Duration::from_secs(3);
    let mut last_path_scan = Instant::now() - Duration::from_secs(10);
    let mut cached_ifaces: Vec<direct_radio::LocalIface> = if enable_live_io {
        direct_radio::enumerate_local_ifaces()
    } else {
        Vec::new()
    };
    let mut zones_dirty = true;
    let mut fullscreen_cache = (false, Instant::now() - Duration::from_secs(5));
    let mut local_dpi_cache = (driver.cursor_dpi(), Instant::now());
    let mut snap_rev: u64 = 1;
    let mut pending_cev: Option<CapturedEvent> = None;
    let mut pending_ev: Option<InternalEvent> = None;

    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }

        if last_mon_refresh.elapsed() >= Duration::from_secs(2) {
            let fresh = driver.monitors();
            if fresh != cached_monitors {
                cached_monitors = fresh.clone();
                zones_dirty = true;
                let st = shared.lock().unwrap();
                for l in st.out_links.values() {
                    let _ = l.tx.send(WireMsg::MonitorsUpdate {
                        monitors: fresh.clone(),
                    });
                }
                for l in st.in_links.values() {
                    let _ = l.tx.send(WireMsg::MonitorsUpdate {
                        monitors: fresh.clone(),
                    });
                }
            }
            last_mon_refresh = Instant::now();
        }

        if local_dpi_cache.1.elapsed() >= Duration::from_millis(250) {
            local_dpi_cache = (driver.cursor_dpi(), Instant::now());
        }

        let mut dirty = false;

        // 1. Drain UI Commands
        while let Ok(cmd) = cmd_rx.try_recv() {
            dirty = true;
            zones_dirty = true;
            match cmd {
                MeshCommand::Shutdown => {
                    if let Some(mut ole) = rx_ole_drag.take() {
                        ole.cancel();
                    }
                    shutdown.store(true, Ordering::SeqCst);
                    capture_ctl.set_redirecting(false);
                    driver.release_all_injected();
                    // Quitting: give Windows its own mics back now. (Reloads keep them saved, and
                    // the next instance restores them if the shared mic does not resume.)
                    if enable_live_io {
                        restore_mics_on_exit(&mut mic_policy, &audio_inventory, &shared);
                    }
                    return;
                }
                MeshCommand::RestartSelf => {
                    if let Some(mut ole) = rx_ole_drag.take() {
                        ole.cancel();
                    }
                    shared.lock().unwrap().log("Reloading WinGlide…");
                    shutdown.store(true, Ordering::SeqCst);
                    drop(speaker_tx.take()); drop(cam_tx.take());
                    capture_ctl.set_redirecting(false);
                    driver.release_all_injected();
                    config::spawn_self_restart(false);
                    std::process::exit(0);
                }
                MeshCommand::ReloadAll => {
                    if let Some(mut ole) = rx_ole_drag.take() {
                        ole.cancel();
                    }
                    {
                        let mut st = shared.lock().unwrap();
                        st.log("Reloading WinGlide across all connected laptops…");
                        for (pid, l) in &st.out_links {
                            if (l.peer_caps & PROTO_CAPS_V060) != 0 {
                                let _ = l.tx.send(WireMsg::ReloadApp);
                            } else if let Some(in_l) = st.in_links.get(pid)
                                && (in_l.peer_caps & PROTO_CAPS_V060) != 0
                            {
                                let _ = in_l.tx.send(WireMsg::ReloadApp);
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(120));
                    shutdown.store(true, Ordering::SeqCst);
                    drop(speaker_tx.take()); drop(cam_tx.take());
                    capture_ctl.set_redirecting(false);
                    driver.release_all_injected();
                    config::spawn_self_restart(false);
                    std::process::exit(0);
                }
                MeshCommand::PushUpdateToPeer(peer_id) => {
                    if let Ok(exe_path) = std::env::current_exe() {
                        let (target_tx, peer_name, my_name, peer_v060) = {
                            let mut st = shared.lock().unwrap();
                            let resolved_pid = if peer_id.is_empty() {
                                pick_shortcut_peer(&st)
                                    .or_else(|| st.config.peers.first().map(|p| p.id.clone()))
                                    .unwrap_or_default()
                            } else {
                                peer_id
                            };
                            let out_e = st.out_links.get(&resolved_pid);
                            let tx_opt = out_e.map(|l| l.tx.clone());
                            let v060 = out_e.is_some_and(|l| (l.peer_caps & PROTO_CAPS_V060) != 0);
                            let pname = st
                                .config
                                .peers
                                .iter()
                                .find(|p| p.id == resolved_pid)
                                .map(|p| p.display_name().to_string())
                                .unwrap_or_else(|| "Remote Laptop".into());
                            st.log(if v060 {
                                format!("Syncing WinGlide v{} binary to {pname} & auto-reloading…", env!("CARGO_PKG_VERSION"))
                            } else {
                                format!("Sending WinGlide v{} binary to {pname}'s Desktop (run it once there to enable 1-click reload!)", env!("CARGO_PKG_VERSION"))
                            });
                            (tx_opt, pname, st.config.machine_name.clone(), v060)
                        };
                        if let Some(out_tx) = target_tx {
                            let mut bundle = vec![exe_path.clone()];
                            if let Some(dll) = exe_path.parent().map(|d| d.join("winglide_vcam.dll"))
                                && dll.is_file()
                            {
                                bundle.push(dll);
                            }
                            let tid = beam_id_counter;
                            beam_id_counter = beam_id_counter.wrapping_add(1);
                            spawn_beam_sender(
                                tid,
                                peer_name,
                                my_name,
                                bundle,
                                false,
                                false,
                                peer_v060,
                                Arc::new(AtomicBool::new(false)),
                                out_tx,
                                ev_tx.clone(),
                            );
                        }
                    }
                }
                MeshCommand::SetPaused(paused) => {
                    let mut st = shared.lock().unwrap();
                    st.config.paused = paused;
                    let _ = st.config.save_to(&st.settings_path);
                    capture_ctl.paused.store(paused, Ordering::Relaxed);
                    if paused {
                        cancel_tx_live_drag(&st, &mut tx_live_drag);
                        local_drag_paths.clear();
                        end_driving(&mut st, &capture_ctl);
                        end_driven(&mut st, &driver, true);
                        st.log("Crossing paused");
                    } else {
                        st.log("Crossing resumed");
                    }
                }
                MeshCommand::ReconnectPaths => {
                    if enable_live_io {
                        cached_ifaces = direct_radio::enumerate_local_ifaces();
                    }
                    let mut st = shared.lock().unwrap();
                    st.last_link_migration.clear();
                    sync_udp_sessions(&st, &mut udp_sessions);
                    if fast_udp_port > 0 && st.config.auto_direct_link {
                        let offer =
                            build_direct_offer(fast_udp_port, enable_live_io, &wfd_ips, &wfd_ssid);
                        for l in st.out_links.values() {
                            let _ = l.tx.send(offer.clone());
                        }
                        for l in st.in_links.values() {
                            let _ = l.tx.send(offer.clone());
                        }
                        if let Some(ref sock) = fast_udp {
                            let now_us = qpc_origin.elapsed().as_micros() as u64;
                            for sess in udp_sessions.values_mut() {
                                send_session_probes(sock, sess, now_us, &mut fast_pkt_scratch);
                            }
                        }
                    }
                    if enable_live_io && st.config.auto_direct_link {
                        for p in &st.config.peers {
                            if !p.name.trim().is_empty() {
                                let _ = wfd_assoc_tx.send((p.name.clone(), true));
                            }
                        }
                    }
                    st.log("Re-scanning USB-C, Ethernet, Wi-Fi Direct, and Wi-Fi paths…");
                    last_path_scan = Instant::now() - Duration::from_secs(4);
                    dirty = true;
                }
                MeshCommand::UpdateConfig(mut next_cfg) => {
                    let mut st = shared.lock().unwrap();
                    let pref_changed =
                        next_cfg.transport_preference != st.config.transport_preference;
                    next_cfg.machine_id = st.config.machine_id.clone();
                    next_cfg.peers = st.config.peers.clone();
                    // Preserve coordinator/peer-owned audio & camera routing state so a stale UI
                    // snapshot in `update_cfg` never silently clobbers active speaker/cam/mic state.
                    next_cfg.speaker_share_mode = st.config.speaker_share_mode;
                    next_cfg.speaker_receive_from_peer = st.config.speaker_receive_from_peer.clone();
                    next_cfg.cam_receive_from_peer = st.config.cam_receive_from_peer.clone();
                    next_cfg.saved_default_mics = st.config.saved_default_mics.clone();
                    next_cfg.normalize();
                    capture_ctl.paused.store(next_cfg.paused, Ordering::Relaxed);
                    capture_ctl.apply_trigger_config(
                        next_cfg.shortcut_enabled,
                        next_cfg.trigger_vk,
                        next_cfg.trigger_style,
                        next_cfg.double_tap_ms,
                    );
                    st.config = next_cfg;
                    let _ = st.config.save_to(&st.settings_path);
                    if pref_changed {
                        let pref = st.config.transport_preference;
                        st.last_link_migration.clear();
                        sync_udp_sessions(&st, &mut udp_sessions);
                        if fast_udp_port > 0 && st.config.auto_direct_link {
                            let offer = build_direct_offer(
                                fast_udp_port,
                                enable_live_io,
                                &wfd_ips,
                                &wfd_ssid,
                            );
                            for l in st.out_links.values() {
                                let _ = l.tx.send(offer.clone());
                            }
                            for l in st.in_links.values() {
                                let _ = l.tx.send(offer.clone());
                            }
                            if let Some(ref sock) = fast_udp {
                                let now_us = qpc_origin.elapsed().as_micros() as u64;
                                for sess in udp_sessions.values_mut() {
                                    send_session_probes(sock, sess, now_us, &mut fast_pkt_scratch);
                                }
                            }
                        }
                        if enable_live_io
                            && pref == crate::config::TransportPreference::WifiDirect
                        {
                            for p in &st.config.peers {
                                if !p.name.trim().is_empty() {
                                    let _ = wfd_assoc_tx.send((p.name.clone(), true));
                                }
                            }
                        }
                        st.log(format!("Connection preference changed -> {}", pref.label()));
                        last_path_scan = Instant::now() - Duration::from_secs(4);
                        dirty = true;
                    }
                }
                MeshCommand::AssignSide { peer_id, side } => {
                    let mut st = shared.lock().unwrap();
                    let assigned = st.config.assign_peer_side(&peer_id, side);
                    let _ = st.config.save_to(&st.settings_path);
                    let set_at = config::unix_now();
                    let my_id = st.config.machine_id.clone();
                    let paired_ids = st.paired_ids();
                    if let Some(link) = st.out_links.get(&peer_id) {
                        let _ = link.tx.send(WireMsg::Arrangement {
                            side_facing_you: assigned,
                            set_at,
                            by: my_id,
                            paired_ids,
                        });
                    }
                }
                MeshCommand::AssignPeerMonitor {
                    peer_id,
                    source_monitor,
                } => {
                    let mut st = shared.lock().unwrap();
                    let cur_side = st
                        .config
                        .peers
                        .iter()
                        .find(|p| p.id == peer_id)
                        .and_then(|p| p.side);
                    st.config
                        .assign_peer_side_scoped(&peer_id, cur_side, source_monitor);
                    let _ = st.config.save_to(&st.settings_path);
                }
                MeshCommand::SetPeerFlags {
                    peer_id,
                    send_enabled,
                    allow_drive,
                } => {
                    let mut st = shared.lock().unwrap();
                    if let Some(p) = st.config.peers.iter_mut().find(|p| p.id == peer_id) {
                        p.send_enabled = send_enabled;
                        p.allow_drive = allow_drive;
                    }
                    let _ = st.config.save_to(&st.settings_path);
                    if !send_enabled && st.driving_peer.as_deref() == Some(peer_id.as_str()) {
                        end_driving(&mut st, &capture_ctl);
                    }
                    if !send_enabled {
                        st.out_links.remove(&peer_id);
                    }
                    if !allow_drive && st.driven_by.as_ref().is_some_and(|(id, _)| id == &peer_id) {
                        end_driven(&mut st, &driver, true);
                    }
                    if let Some(in_l) = st.in_links.get(&peer_id) {
                        let _ = in_l.tx.send(WireMsg::AcceptsUpdate {
                            accepts: allow_drive,
                        });
                    }
                }
                MeshCommand::RemovePeer(peer_id) => {
                    let mut st = shared.lock().unwrap();
                    if st.driving_peer.as_deref() == Some(peer_id.as_str()) {
                        end_driving(&mut st, &capture_ctl);
                    }
                    if st.driven_by.as_ref().is_some_and(|(id, _)| id == &peer_id) {
                        end_driven(&mut st, &driver, false);
                    }
                    st.out_links.remove(&peer_id);
                    st.in_links.remove(&peer_id);
                    st.config.peers.retain(|p| p.id != peer_id);
                    let _ = st.config.save_to(&st.settings_path);
                    st.log("Removed paired laptop");
                }
                MeshCommand::StartPairHost => {
                    let mut st = shared.lock().unwrap();
                    let pin = crypto::generate_six_digit_pin();
                    let pair_id = String::new();
                    st.pair_host = Some(ActivePairHost {
                        pin: pin.clone(),
                        pair_id,
                        expires_at: Instant::now() + Duration::from_secs(60),
                        consumed: false,
                    });
                    st.pair_notice = None;
                    st.log(format!("Showing 6-digit pairing code {pin} (60s)"));
                }
                MeshCommand::CancelPairHost => {
                    let mut st = shared.lock().unwrap();
                    st.pair_host = None;
                }
                MeshCommand::JoinPair { host, port, pin } => {
                    let (req_ident, free_side) = {
                        let mut st = shared.lock().unwrap();
                        st.pair_notice =
                            Some((true, format!("Pairing with {host}:{port}…"), Instant::now()));
                        (
                            PairIdentity {
                                id: st.config.machine_id.clone(),
                                name: st.config.machine_name.clone(),
                                port: bound_port,
                                hw_mac: String::new(),
                            },
                            st.config.next_free_side(),
                        )
                    };
                    let tx_p = ev_tx.clone();
                    thread::spawn(move || {
                        run_join_pair_client(
                            host,
                            port,
                            pin,
                            Some(String::new()),
                            req_ident,
                            free_side,
                            tx_p,
                        )
                    });
                }
                MeshCommand::SendInputTo(peer_id) => {
                    let mut st = shared.lock().unwrap();
                    start_driving_peer(
                        &mut st,
                        &peer_id,
                        None,
                        0.5,
                        local_dpi_cache.0,
                        &capture_ctl,
                        &clipboard_worker,
                        &ev_tx,
                        enable_live_io,
                    );
                }
                MeshCommand::BringInputHome => {
                    let mut st = shared.lock().unwrap();
                    cancel_tx_live_drag(&st, &mut tx_live_drag);
                    local_drag_paths.clear();
                    if st.driving_peer.is_some() {
                        end_driving(&mut st, &capture_ctl);
                        local_edge.arm_arrival_grace(Instant::now());
                    }
                    if st.driven_by.is_some() {
                        end_driven(&mut st, &driver, true);
                    }
                }
                MeshCommand::WakePeer(peer_id) => {
                    let mac = {
                        let st = shared.lock().unwrap();
                        st.config
                            .peers
                            .iter()
                            .find(|p| p.id == peer_id)
                            .map(|p| p.hw_mac.clone())
                            .unwrap_or_default()
                    };
                    if send_wol(&mac) {
                        shared.lock().unwrap().log("Sent Wake-on-LAN magic packet");
                    }
                }
                MeshCommand::SetBeamDestOverride(dir) => {
                    shared.lock().unwrap().beam_dest_override = dir;
                }
                MeshCommand::RefreshAudioInventory => {
                    let tx_inv = ev_tx.clone();
                    thread::spawn(move || {
                        let inv = audio_bridge::probe_audio_inventory();
                        let _ = tx_inv.send(InternalEvent::AudioInventoryReady(inv));
                    });
                }
                MeshCommand::RefreshCameraInventory => {
                    cam_vcam_last_try = Instant::now() - Duration::from_secs(10);
                    let tx_inv = ev_tx.clone();
                    thread::spawn(move || {
                        let inv = cam_bridge::enumerate_cameras();
                        let _ = tx_inv.send(InternalEvent::CameraInventoryReady(inv));
                    });
                }
                MeshCommand::SetLocalMicMode(mode) => {
                    let mut st = shared.lock().unwrap();
                    st.config.mic_share_mode = mode;
                    let _ = st.config.save_to(&st.settings_path);
                    st.log(format!("Local microphone sharing set to {}", mode.as_str()));
                    last_diag_broadcast = Instant::now() - Duration::from_secs(10);
                }
                MeshCommand::RunLocalAudioAction(action) => {
                    if action == "unmute_speaker" {
                        drop(speaker_tx.take());
                        speaker_tx_peer_lost_at = None;
                        let mut st = shared.lock().unwrap();
                        if st.config.speaker_share_mode != SpeakerShareMode::Off {
                            st.config.speaker_share_mode = SpeakerShareMode::Off;
                            let _ = st.config.save_to(&st.settings_path);
                            notify_peers_speaker_stopped(&st);
                            st.log("Stopped speaker sharing and unmuted local speaker");
                        }
                    } else if action == "repair_audio" {
                        drop(mic_rx.take());
                        mic_rx_last_attempt = None;
                    }
                    spawn_local_audio_action(&action, &ev_tx, false);
                }
                MeshCommand::SendRemoteAudioAction { peer_id, action } => {
                    let mut st = shared.lock().unwrap();
                    let resolved_pid = if peer_id.is_empty() {
                        pick_shortcut_peer(&st)
                            .or_else(|| st.config.peers.first().map(|p| p.id.clone()))
                            .unwrap_or_default()
                    } else {
                        peer_id
                    };
                    let link_tx = st
                        .out_links
                        .get(&resolved_pid)
                        .map(|l| l.tx.clone())
                        .or_else(|| st.in_links.get(&resolved_pid).map(|l| l.tx.clone()));
                    let pname = st
                        .config
                        .peers
                        .iter()
                        .find(|p| p.id == resolved_pid)
                        .map(|p| p.display_name().to_string())
                        .unwrap_or_else(|| "Remote Laptop".into());
                    if let Some(tx) = link_tx {
                        let _ = tx.send(WireMsg::RemoteAudioAction {
                            action: action.clone(),
                        });
                        st.log(format!("Sent remote audio check/action '{action}' to {pname}"));
                    } else {
                        st.log(format!("Cannot run '{action}': {pname} is currently offline"));
                    }
                }
                MeshCommand::PrepareHelperUninstall { scope, done } => {
                    if scope.virtual_mic {
                        // Drop live mic/speaker streams first so VB-Audio endpoints are released
                        // and `LocalSpeakerMuteGuard::drop` restores any speaker we muted.
                        drop(mic_tx.take());
                        drop(mic_rx.take());
                        drop(speaker_tx.take());
                        drop(speaker_rx.take());
                        mic_rx_last_attempt = None;
                        speaker_rx_last_attempt = None;
                        mic_tx_error.clear();
                        speaker_error.clear();
                        if enable_live_io {
                            mic_policy.unpin();
                            restore_mics_on_exit(&mut mic_policy, &audio_inventory, &shared);
                        }
                        let mut st = shared.lock().unwrap();
                        st.config.mic_share_mode = MicShareMode::Off;
                        st.config.speaker_share_mode = SpeakerShareMode::Off;
                        st.config.speaker_receive_from_peer = None;
                        let _ = st.config.save_to(&st.settings_path);
                        for l in st.out_links.values() {
                            if (l.peer_caps & PROTO_CAPS_V050) != 0 {
                                let _ = l.tx.send(WireMsg::RequestPeerMic {
                                    mode: MicShareMode::Off,
                                });
                            }
                        }
                        st.log("Stopped audio sharing & restored Windows default mic before helper removal");
                    }
                    if scope.virtual_cam {
                        // Synchronously stop & remove MF virtual camera + close shared-memory
                        // files before `regsvr32 /u` deletes `C:\ProgramData\WinGlide`.
                        drop(cam_tx.take());
                        let old_vcam = cam_vcam.lock().ok().and_then(|mut g| g.take());
                        drop(old_vcam);
                        cam_rx_in_demand = false;
                        cam_remote_demand = None;
                        cam_error.clear();
                        let mut st = shared.lock().unwrap();
                        st.config.cam_share_mode = CamShareMode::Off;
                        st.config.cam_receive_from_peer = None;
                        let _ = st.config.save_to(&st.settings_path);
                        st.log("Stopped virtual camera session before helper removal");
                    }
                    let (lock, cv) = &*done;
                    if let Ok(mut ready) = lock.lock() {
                        *ready = true;
                        cv.notify_all();
                    }
                }
                MeshCommand::RequestRemoteCam { peer_id, enable } => {
                    let mut st = shared.lock().unwrap();
                    let resolved_pid = if peer_id.is_empty() {
                        pick_shortcut_peer(&st)
                            .or_else(|| st.config.peers.first().map(|p| p.id.clone()))
                            .unwrap_or_default()
                    } else {
                        peer_id
                    };
                    if enable {
                        st.config.allow_remote_cam = true;
                        st.config.cam_share_mode = CamShareMode::Off;
                        st.config.cam_receive_from_peer = if resolved_pid.is_empty() {
                            None
                        } else {
                            Some(resolved_pid.clone())
                        };
                    } else {
                        st.config.cam_receive_from_peer = None;
                    }
                    let _ = st.config.save_to(&st.settings_path);
                    cam_error.clear();
                    cam_vcam_last_try = Instant::now() - Duration::from_secs(10);
                    let peer_link = st
                        .out_links
                        .get(&resolved_pid)
                        .map(|l| (l.tx.clone(), l.peer_caps))
                        .or_else(|| {
                            st.in_links
                                .get(&resolved_pid)
                                .map(|l| (l.tx.clone(), l.peer_caps))
                        });
                    let pname = st
                        .config
                        .peers
                        .iter()
                        .find(|p| p.id == resolved_pid)
                        .map(|p| p.display_name().to_string())
                        .unwrap_or_else(|| "Remote Laptop".into());
                    match peer_link {
                        Some((tx, caps)) if (caps & PROTO_CAPS_V090_WEBCAM) != 0 => {
                            let _ = tx.send(WireMsg::RequestRemoteCam {
                                enable,
                                receive_from_sender: false,
                            });
                            st.log(if enable {
                                format!("Enabled on-demand virtual camera from {pname} (LED stays off until an app opens WinGlide Camera)")
                            } else {
                                format!("Stopped receiving camera from {pname}")
                            });
                        }
                        Some(_) if enable => {
                            st.log(format!(
                                "Sync {pname} to WinGlide v0.9.0+ to enable shared webcam"
                            ));
                        }
                        _ => {}
                    }
                    dirty = true;
                }
                MeshCommand::OfferLocalCam { peer_id, enable } => {
                    let mut st = shared.lock().unwrap();
                    let resolved_pid = if peer_id.is_empty() {
                        pick_shortcut_peer(&st)
                            .or_else(|| st.config.peers.first().map(|p| p.id.clone()))
                            .unwrap_or_default()
                    } else {
                        peer_id
                    };
                    st.config.cam_share_mode = if enable {
                        CamShareMode::OnDemand
                    } else {
                        CamShareMode::Off
                    };
                    st.config.cam_receive_from_peer = None;
                    let _ = st.config.save_to(&st.settings_path);
                    if !enable {
                        cam_remote_demand = None;
                    }
                    cam_error.clear();
                    let peer_link = st
                        .out_links
                        .get(&resolved_pid)
                        .map(|l| (l.tx.clone(), l.peer_caps))
                        .or_else(|| {
                            st.in_links
                                .get(&resolved_pid)
                                .map(|l| (l.tx.clone(), l.peer_caps))
                        });
                    let pname = st
                        .config
                        .peers
                        .iter()
                        .find(|p| p.id == resolved_pid)
                        .map(|p| p.display_name().to_string())
                        .unwrap_or_else(|| "Remote Laptop".into());
                    match peer_link {
                        Some((tx, caps)) if (caps & PROTO_CAPS_V090_WEBCAM) != 0 => {
                            let _ = tx.send(WireMsg::RequestRemoteCam {
                                enable: false,
                                receive_from_sender: enable,
                            });
                            st.log(if enable {
                                format!("Offering this laptop's webcam to {pname} (on demand · LED stays off until opened)")
                            } else {
                                "Turned off shared webcam".into()
                            });
                        }
                        Some(_) if enable => {
                            st.log(format!(
                                "Sync {pname} to WinGlide v0.9.0+ to receive this laptop's webcam"
                            ));
                        }
                        _ => {}
                    }
                    dirty = true;
                }
                MeshCommand::UseRemoteSpeaker { peer_id, enable } => {
                    let mut st = shared.lock().unwrap();
                    let resolved_pid = if peer_id.is_empty() {
                        pick_shortcut_peer(&st)
                            .or_else(|| st.config.peers.first().map(|p| p.id.clone()))
                            .unwrap_or_default()
                    } else {
                        peer_id
                    };
                    st.config.speaker_share_mode = if enable {
                        SpeakerShareMode::StreamToPeer
                    } else {
                        SpeakerShareMode::Off
                    };
                    st.config.speaker_receive_from_peer = None;
                    let _ = st.config.save_to(&st.settings_path);
                    speaker_error.clear();
                    speaker_tx_last_try = Instant::now() - Duration::from_secs(10);
                    if !enable {
                        speaker_tx = None;
                        drop_speaker_rx_async(&mut speaker_rx);
                    }
                    let peer_link = st
                        .out_links
                        .get(&resolved_pid)
                        .map(|l| (l.tx.clone(), l.peer_caps))
                        .or_else(|| {
                            st.in_links
                                .get(&resolved_pid)
                                .map(|l| (l.tx.clone(), l.peer_caps))
                        });
                    let pname = st
                        .config
                        .peers
                        .iter()
                        .find(|p| p.id == resolved_pid)
                        .map(|p| p.display_name().to_string())
                        .unwrap_or_else(|| "Remote Laptop".into());
                    match peer_link {
                        Some((tx, caps)) if (caps & PROTO_CAPS_V010_SPEAKER) != 0 => {
                            let _ = tx.send(WireMsg::RequestRemoteSpeaker {
                                ask_peer_to_stream: false,
                                stream_to_peer: enable,
                            });
                            st.log(if enable {
                                format!("Streaming this laptop's 48 kHz stereo audio to {pname}'s speaker")
                            } else {
                                "Turned off shared speaker".into()
                            });
                        }
                        Some(_) if enable => {
                            st.log(format!(
                                "Sync {pname} to WinGlide v0.10.0+ to use {pname}'s attached speaker"
                            ));
                        }
                        _ => {}
                    }
                    dirty = true;
                }
                MeshCommand::ShareLocalSpeaker { peer_id, enable } => {
                    let mut st = shared.lock().unwrap();
                    let resolved_pid = if peer_id.is_empty() {
                        pick_shortcut_peer(&st)
                            .or_else(|| st.config.peers.first().map(|p| p.id.clone()))
                            .unwrap_or_default()
                    } else {
                        peer_id
                    };
                    if enable {
                        st.config.allow_remote_speaker = true;
                        st.config.speaker_share_mode = SpeakerShareMode::Off;
                        st.config.speaker_receive_from_peer = if resolved_pid.is_empty() {
                            None
                        } else {
                            Some(resolved_pid.clone())
                        };
                        speaker_tx = None;
                    } else {
                        st.config.speaker_receive_from_peer = None;
                        drop_speaker_rx_async(&mut speaker_rx);
                    }
                    let _ = st.config.save_to(&st.settings_path);
                    speaker_error.clear();
                    speaker_rx_last_attempt = None;
                    let peer_link = st
                        .out_links
                        .get(&resolved_pid)
                        .map(|l| (l.tx.clone(), l.peer_caps))
                        .or_else(|| {
                            st.in_links
                                .get(&resolved_pid)
                                .map(|l| (l.tx.clone(), l.peer_caps))
                        });
                    let pname = st
                        .config
                        .peers
                        .iter()
                        .find(|p| p.id == resolved_pid)
                        .map(|p| p.display_name().to_string())
                        .unwrap_or_else(|| "Remote Laptop".into());
                    match peer_link {
                        Some((tx, caps)) if (caps & PROTO_CAPS_V010_SPEAKER) != 0 => {
                            let _ = tx.send(WireMsg::RequestRemoteSpeaker {
                                ask_peer_to_stream: enable,
                                stream_to_peer: false,
                            });
                            st.log(if enable {
                                format!("Sharing this laptop's attached speaker for {pname} (48 kHz Stereo)")
                            } else {
                                format!("Stopped sharing local speaker with {pname}")
                            });
                        }
                        Some(_) if enable => {
                            st.log(format!(
                                "Sync {pname} to WinGlide v0.10.0+ to play {pname}'s audio here"
                            ));
                        }
                        _ => {}
                    }
                    dirty = true;
                }
                MeshCommand::SetPeerDevice {
                    peer_id,
                    kind,
                    device,
                } => {
                    let mut st = shared.lock().unwrap();
                    let resolved_pid = if peer_id.is_empty() {
                        pick_shortcut_peer(&st)
                            .or_else(|| st.config.peers.first().map(|p| p.id.clone()))
                            .unwrap_or_default()
                    } else {
                        peer_id
                    };
                    let peer_link = st
                        .out_links
                        .get(&resolved_pid)
                        .map(|l| l.tx.clone())
                        .or_else(|| st.in_links.get(&resolved_pid).map(|l| l.tx.clone()));
                    if let Some(tx) = peer_link {
                        let _ = tx.send(WireMsg::SetRemoteDevice {
                            kind: kind.clone(),
                            device: device.clone(),
                        });
                        // Optimistically reflect selection locally until next PeerDiag arrives.
                        if let Some(diag) = peer_diags.get_mut(&resolved_pid) {
                            match kind.as_str() {
                                "speaker" => diag.speaker_output_target = device.clone(),
                                "mic" => diag.mic_input_source = device.clone(),
                                "cam" => diag.cam_input_source = device.clone(),
                                _ => {}
                            }
                        }
                        st.log(format!("Switched remote {kind} device -> {device}"));
                        dirty = true;
                    }
                }
                MeshCommand::SetWindowsDefaultMic(ep_id) => {
                    // Choosing the WinGlide mic pins it briefly; choosing your own is respected.
                    mic_policy.user_selected(
                        &ep_id,
                        audio_inventory.virtual_mic_capture_id.as_deref(),
                        monotonic_ms(),
                    );
                    let tx_inv = ev_tx.clone();
                    thread::spawn(move || {
                        let _ = audio_bridge::set_windows_default_microphone(&ep_id);
                        let inv = audio_bridge::probe_audio_inventory();
                        let _ = tx_inv.send(InternalEvent::AudioInventoryReady(inv));
                    });
                }
                MeshCommand::RequestRemoteMic { peer_id, mode } => {
                    let mut st = shared.lock().unwrap();
                    let resolved_pid = if peer_id.is_empty() {
                        pick_shortcut_peer(&st)
                            .or_else(|| st.config.peers.first().map(|p| p.id.clone()))
                            .unwrap_or_default()
                    } else {
                        peer_id
                    };
                    st.config.allow_remote_mic = true;
                    // Half-duplex anti-echo guard: turn off local mic broadcast when pulling remote mic here!
                    if mode != MicShareMode::Off {
                        st.config.mic_share_mode = MicShareMode::Off;
                    }
                    let _ = st.config.save_to(&st.settings_path);
                    // The WinGlide mic is selected now and kept while the peer's mic plays; if it
                    // never starts, or stops, Windows gets its own mic back (see `mic_default`).
                    if mode != MicShareMode::Off {
                        mic_policy.pin(monotonic_ms());
                    } else {
                        mic_policy.unpin();
                    }
                    let peer_link = st
                        .out_links
                        .get(&resolved_pid)
                        .map(|l| (l.tx.clone(), l.peer_caps))
                        .or_else(|| {
                            st.in_links
                                .get(&resolved_pid)
                                .map(|l| (l.tx.clone(), l.peer_caps))
                        });
                    let pname = st
                        .config
                        .peers
                        .iter()
                        .find(|p| p.id == resolved_pid)
                        .map(|p| p.display_name().to_string())
                        .unwrap_or_else(|| "Remote Laptop".into());
                    match peer_link {
                        Some((tx, caps)) if (caps & PROTO_CAPS_V050) != 0 => {
                            let _ = tx.send(WireMsg::RequestPeerMic { mode });
                            st.log(format!(
                                "Requested {pname}'s microphone ({}) + selected local shared mic",
                                mode.as_str()
                            ));
                        }
                        Some(_) => {
                            st.log(format!(
                                "{pname} is running WinGlide v0.4.0 — update {pname} to v0.5.0 for 1-click remote mic pull (or enable Share Microphone on {pname})"
                            ));
                        }
                        None => {
                            st.log(format!("Cannot request mic: {pname} is currently offline"));
                        }
                    }
                }
                MeshCommand::StartLiveDragTo { peer_id, paths } => {
                    let mut st = shared.lock().unwrap();
                    start_driving_peer(
                        &mut st,
                        &peer_id,
                        Some(Side::Left),
                        0.5,
                        local_dpi_cache.0,
                        &capture_ctl,
                        &clipboard_worker,
                        &ev_tx,
                        enable_live_io,
                    );
                    if let Some(link) = st.out_links.get(&peer_id) {
                        let out_tx = link.tx.clone();
                        let caps = link.peer_caps;
                        let pname = st
                            .config
                            .peers
                            .iter()
                            .find(|p| p.id == peer_id)
                            .map(|p| p.display_name().to_string())
                            .unwrap_or_else(|| "Remote Laptop".into());
                        let my_name = st.config.machine_name.clone();
                        drop(st);
                        let tid = beam_id_counter;
                        beam_id_counter = beam_id_counter.wrapping_add(1);
                        let peer_v050 = (caps & PROTO_CAPS_V050) != 0;
                        let cancel_flag = Arc::new(AtomicBool::new(false));
                        spawn_beam_sender(
                            tid,
                            pname,
                            my_name,
                            paths.clone(),
                            false,
                            peer_v050,
                            false,
                            Arc::clone(&cancel_flag),
                            out_tx,
                            ev_tx.clone(),
                        );
                        if peer_v050 {
                            tx_live_drag = Some((peer_id, tid, cancel_flag, paths));
                        }
                    }
                }
                MeshCommand::BeamPaths {
                    peer_id,
                    paths,
                    is_clipboard,
                } => {
                    let (target_tx, peer_name, my_name) = {
                        let st = shared.lock().unwrap();
                        let resolved_pid = if peer_id.is_empty() {
                            pick_shortcut_peer(&st).unwrap_or_default()
                        } else {
                            peer_id
                        };
                        let tx_opt = st.out_links.get(&resolved_pid).map(|l| l.tx.clone());
                        let pname = st
                            .config
                            .peers
                            .iter()
                            .find(|p| p.id == resolved_pid)
                            .map(|p| p.display_name().to_string())
                            .unwrap_or_else(|| "Remote Laptop".into());
                        (tx_opt, pname, st.config.machine_name.clone())
                    };
                    if let Some(out_tx) = target_tx {
                        let tid = beam_id_counter;
                        beam_id_counter = beam_id_counter.wrapping_add(1);
                        let tx_ev = ev_tx.clone();
                        spawn_beam_sender(
                            tid,
                            peer_name,
                            my_name,
                            paths,
                            is_clipboard,
                            false,
                            false,
                            Arc::new(AtomicBool::new(false)),
                            out_tx,
                            tx_ev,
                        );
                    } else if !is_clipboard {
                        shared
                            .lock()
                            .unwrap()
                            .log("Cannot beam folder: target laptop is offline");
                    }
                }
            }
        }

        // 2. Drain Network, Audio, Clipboard & Pairing Events (with MouseMove burst coalescing)
        loop {
            let Some(ev) = pending_ev.take().or_else(|| ev_rx.try_recv().ok()) else {
                break;
            };
            match ev {
                InternalEvent::AudioInventoryReady(inv) => {
                    audio_inventory = inv;
                    last_diag_broadcast = Instant::now() - Duration::from_secs(10);
                    dirty = true;
                }
                InternalEvent::AudioActionCompleted {
                    inv,
                    diag_lines,
                    self_test,
                    log_msg,
                } => {
                    if let Some(inv) = inv {
                        audio_inventory = inv;
                    }
                    if !diag_lines.is_empty() {
                        local_audio_diag = diag_lines;
                    }
                    if let Some(st_line) = self_test {
                        local_self_test = st_line;
                    }
                    if let Some(msg) = log_msg {
                        shared.lock().unwrap().log(msg);
                    }
                    last_diag_broadcast = Instant::now() - Duration::from_secs(10);
                    dirty = true;
                }
                InternalEvent::CameraInventoryReady(inv) => {
                    camera_inventory = inv;
                    last_diag_broadcast = Instant::now() - Duration::from_secs(10);
                    dirty = true;
                }
                InternalEvent::VirtualCameraStarted { peer_id, result } => {
                    cam_vcam_starting = false;
                    let still_wanted = shared.lock().unwrap().config.cam_receive_from_peer.as_deref()
                        == Some(peer_id.as_str());
                    match result {
                        Ok(sess) if still_wanted => {
                            let cname = sess.friendly_name.clone();
                            let old = cam_vcam
                                .lock()
                                .ok()
                                .and_then(|mut g| g.replace((peer_id, sess)));
                            if let Some(old) = old {
                                thread::spawn(move || drop(old));
                            }
                            cam_error.clear();
                            shared.lock().unwrap().log(format!(
                                "Virtual webcam ready: \"{cname}\" (select it in Zoom, Teams, Meet, Chrome or Camera)"
                            ));
                            dirty = true;
                        }
                        Ok(sess) => {
                            thread::spawn(move || drop(sess));
                        }
                        Err(e) => {
                            if cam_error != e {
                                cam_error = e;
                                dirty = true;
                            }
                        }
                    }
                }
                InternalEvent::CameraTxStarted { source, result } => {
                    cam_tx_starting = false;
                    match result {
                        Ok(stream) if cam_tx_wanted => {
                            let dev = stream.device_name.clone();
                            if let Some(old) = cam_tx.replace(stream) {
                                thread::spawn(move || drop(old));
                            }
                            active_cam_source = source;
                            cam_error.clear();
                            shared
                                .lock()
                                .unwrap()
                                .log(format!("Streaming webcam ({dev}) at 720p30 on demand"));
                            dirty = true;
                        }
                        Ok(stream) => {
                            // Nobody wants it any more: close it (and its light) off this thread.
                            thread::spawn(move || drop(stream));
                        }
                        Err(e) => {
                            if cam_error != e {
                                cam_error = e.clone();
                                shared
                                    .lock()
                                    .unwrap()
                                    .log(format!("Webcam share failed: {e}"));
                                dirty = true;
                            }
                        }
                    }
                }
                InternalEvent::SpeakerRxStarted { target, result } => {
                    speaker_rx_starting = false;
                    let still_matches = speaker_rx_wanted
                        && shared.lock().unwrap().config.speaker_output_target == target;
                    match result {
                        Ok(s) if still_matches => {
                            let sink = s.sink_name.clone();
                            if let Some(old) = speaker_rx.replace((s, target, Instant::now())) {
                                thread::spawn(move || drop(old));
                            }
                            speaker_error.clear();
                            shared.lock().unwrap().log(format!(
                                "Shared speaker RX ready on '{sink}' (48 kHz Stereo)"
                            ));
                            dirty = true;
                        }
                        Ok(s) => {
                            thread::spawn(move || drop(s));
                        }
                        Err(e) => {
                            if speaker_error != e {
                                speaker_error = e;
                                dirty = true;
                            }
                        }
                    }
                }
                InternalEvent::CameraTxFrameReady => {
                    let frame = cam_latest_tx.lock().ok().and_then(|mut g| g.take());
                    if let Some((seq, width, height, jpeg)) = frame
                        && let Some((ref target_pid, _)) = cam_remote_demand
                    {
                        let st = shared.lock().unwrap();
                        if !st.config.paused && st.config.cam_share_mode == CamShareMode::OnDemand {
                            let tx_opt = st
                                .out_links
                                .get(target_pid)
                                .map(|l| l.tx.clone())
                                .or_else(|| st.in_links.get(target_pid).map(|l| l.tx.clone()));
                            // At most two frames wait on the link, so keystrokes never queue
                            // behind seconds of video on a slow link; extra frames are dropped.
                            if let Some(tx) = tx_opt
                                && CAM_FRAME_GATE.try_enqueue(monotonic_ms())
                            {
                                let _ = tx.send(WireMsg::CameraFrame {
                                    seq,
                                    width,
                                    height,
                                    jpeg,
                                });
                            }
                        }
                    }
                }
                InternalEvent::LocalDragCandidate(paths) => {
                    if (capture_ctl.held_buttons_mask.load(Ordering::Relaxed) & 1) != 0
                        && local_press_pos.is_some()
                    {
                        local_drag_paths = paths;
                    }
                }
                InternalEvent::DrivenDragCandidate(paths) => {
                    let mut st = shared.lock().unwrap();
                    if st.driven_press_pos.is_some() {
                        st.driven_drag_paths = paths;
                    }
                }
                InternalEvent::OleDragFinished(outcome) => {
                    let prev_ole = if rx_ole_drag
                        .as_ref()
                        .is_some_and(|o| o.transfer_id == outcome.transfer_id)
                    {
                        rx_ole_drag.take()
                    } else {
                        None
                    };
                    let drop_req_pt = prev_ole.as_ref().and_then(|o| o.drop_requested_at);
                    let mut st = shared.lock().unwrap();
                    if outcome.handled_natively {
                        let effect_lbl = format!("Windows Shell Drop (0x{:x})", outcome.drop_effect);
                        if let Some((done, staged_roots)) = beam_rx_hub
                            .complete_native_ole_drop(&outcome.peer_id, outcome.transfer_id)
                        {
                            active_beam = None;
                            finalize_received_transfer(
                                &mut st,
                                &outcome.peer_id,
                                done,
                                staged_roots,
                                false,
                                enable_live_io,
                                &mut recent_transfers,
                                Some(&effect_lbl),
                            );
                        }
                        if let Some((ref mut g, _, _)) = rx_live_drag
                            && g.transfer_id == outcome.transfer_id
                        {
                            rx_live_drag = None;
                        }
                        dirty = true;
                    } else if let Some(pt) = drop_req_pt {
                        if !outcome.started_ok {
                            st.log("OLE drag pad busy — committing live drop directly to target folder");
                        }
                        // Lossless fallback if dropped over a window that returned `DROPEFFECT_NONE` or OLE did not start:
                        let fb = st
                            .beam_dest_override
                            .clone()
                            .unwrap_or_else(|| {
                                config::resolve_beam_destination_dir(st.config.beam_dest)
                            });
                        let (target_dir, target_label) = if enable_live_io {
                            file_beam::resolve_drop_target_at(
                                pt.0,
                                pt.1,
                                &fb,
                                st.config.beam_dest.label(),
                            )
                        } else {
                            (fb, st.config.beam_dest.label().to_string())
                        };
                        if let Some((done, committed, is_cb)) = beam_rx_hub
                            .commit_live_drag_drop(&outcome.peer_id, outcome.transfer_id, target_dir)
                        {
                            active_beam = None;
                            finalize_received_transfer(
                                &mut st,
                                &outcome.peer_id,
                                done,
                                committed,
                                is_cb,
                                enable_live_io,
                                &mut recent_transfers,
                                Some(&target_label),
                            );
                        }
                        if rx_live_drag
                            .as_ref()
                            .is_some_and(|(g, _, _)| g.transfer_id == outcome.transfer_id)
                        {
                            rx_live_drag = None;
                        }
                        dirty = true;
                    } else if rx_live_drag
                        .as_ref()
                        .is_some_and(|(g, _, _)| g.transfer_id == outcome.transfer_id)
                    {
                        beam_rx_hub.cancel_transfer(&outcome.peer_id, outcome.transfer_id);
                        rx_live_drag = None;
                        active_beam = None;
                        dirty = true;
                    }
                }
                InternalEvent::BeamTxProgress(prog) => {
                    active_beam = Some(prog);
                    dirty = true;
                }
                InternalEvent::BeamTxCompleted(done) => {
                    active_beam = None;
                    shared.lock().unwrap().log(format!(
                        "Beamed '{}' ({} file{}, {}) to {}",
                        done.title,
                        done.file_count,
                        if done.file_count == 1 { "" } else { "s" },
                        file_beam::format_bytes(done.total_bytes),
                        done.peer_name
                    ));
                    recent_transfers.push_front(done);
                    while recent_transfers.len() > 8 {
                        recent_transfers.pop_back();
                    }
                    dirty = true;
                }
                InternalEvent::BeamTxFailed(err) => {
                    active_beam = None;
                    shared.lock().unwrap().log(format!("Folder beam failed: {err}"));
                    dirty = true;
                }
                InternalEvent::ClipboardFilesCaptured {
                    peer_id,
                    hash,
                    paths,
                } => {
                    let (out_tx, peer_name, my_name) = {
                        let mut st = shared.lock().unwrap();
                        let prev = st.last_hdrop_hash_by_peer.get(&peer_id).copied();
                        if prev == Some(hash) {
                            (None, String::new(), String::new())
                        } else {
                            st.last_hdrop_hash_by_peer.insert(peer_id.clone(), hash);
                            let tx_opt = st.out_links.get(&peer_id).map(|l| l.tx.clone());
                            let pname = st
                                .config
                                .peers
                                .iter()
                                .find(|p| p.id == peer_id)
                                .map(|p| p.display_name().to_string())
                                .unwrap_or_else(|| "Remote Laptop".into());
                            (tx_opt, pname, st.config.machine_name.clone())
                        }
                    };
                    if let Some(tx) = out_tx {
                        let tid = beam_id_counter;
                        beam_id_counter = beam_id_counter.wrapping_add(1);
                        let tx_ev = ev_tx.clone();
                        spawn_beam_sender(
                            tid,
                            peer_name,
                            my_name,
                            paths,
                            true,
                            false,
                            false,
                            Arc::new(AtomicBool::new(false)),
                            tx,
                            tx_ev,
                        );
                    }
                }
                InternalEvent::LocalSpeakerFrame {
                    sample_rate,
                    channels,
                    seq,
                    samples,
                } => {
                    let st = shared.lock().unwrap();
                    if !st.config.paused
                        && st.config.speaker_share_mode == SpeakerShareMode::StreamToPeer
                    {
                        let frame = WireMsg::SpeakerFrame {
                            sample_rate,
                            channels,
                            seq,
                            samples,
                        };
                        let mut encoded_udp = false;
                        // Send to connected v0.10+ peer(s) via Encrypted Direct UDP first (zero TCP head-of-line lag!).
                        let mut targets: BTreeMap<String, Sender<WireMsg>> = BTreeMap::new();
                        for (pid, l) in &st.out_links {
                            if (l.peer_caps & PROTO_CAPS_V010_SPEAKER) != 0 {
                                targets.insert(pid.clone(), l.tx.clone());
                            }
                        }
                        for (pid, l) in &st.in_links {
                            if (l.peer_caps & PROTO_CAPS_V010_SPEAKER) != 0 {
                                targets.entry(pid.clone()).or_insert_with(|| l.tx.clone());
                            }
                        }
                        for (pid, tcp_tx) in targets {
                            let sent_udp = if st.config.auto_direct_link
                                && let Some(ref sock) = fast_udp
                                && let Some(sess) = udp_sessions.get_mut(&pid)
                                && let Some((fast_addr, _, _)) = sess.live_fast_target()
                            {
                                if !encoded_udp {
                                    encoded_udp = encode_fast_wire(
                                        &frame,
                                        &mut fast_wire_scratch,
                                        &mut fast_inner_scratch,
                                    );
                                }
                                encoded_udp
                                    && sess.seal_datagram(&fast_inner_scratch, &mut fast_pkt_scratch)
                                    && sock.send_to(&fast_pkt_scratch, fast_addr).is_ok()
                            } else {
                                false
                            };
                            if !sent_udp {
                                let _ = tcp_tx.send(frame.clone());
                            }
                        }
                    }
                }
                InternalEvent::LocalMicFrame(samples) => {
                    let mut st = shared.lock().unwrap();
                    if !st.config.paused {
                        let frame = WireMsg::AudioFrame {
                            sample_rate: VOICE_SAMPLE_RATE as u16,
                            samples,
                        };
                        match st.config.mic_share_mode {
                            MicShareMode::Off => {}
                            MicShareMode::FollowCursor => {
                                if let Some(pid) = st.driving_peer.clone() {
                                    let caps = st
                                        .out_links
                                        .get(&pid)
                                        .map(|l| l.peer_caps)
                                        .unwrap_or(0);
                                    if peer_safe_from_speaker_echo(&pid, caps, &peer_diags) {
                                        let sent_udp = if st.config.auto_direct_link
                                            && let Some(ref sock) = fast_udp
                                            && let Some(sess) = udp_sessions.get_mut(&pid)
                                            && let Some((fast_addr, _, _)) = sess.live_fast_target()
                                            && encode_fast_wire(
                                                &frame,
                                                &mut fast_wire_scratch,
                                                &mut fast_inner_scratch,
                                            )
                                            && sess
                                                .seal_datagram(&fast_inner_scratch, &mut fast_pkt_scratch)
                                        {
                                            sock.send_to(&fast_pkt_scratch, fast_addr).is_ok()
                                        } else {
                                            false
                                        };
                                        if !sent_udp
                                            && let Some(link) = st.out_links.get(&pid)
                                        {
                                            let _ = link.tx.send(frame);
                                        }
                                    } else if !mic_echo_guard_logged.get(&pid).copied().unwrap_or(false)
                                    {
                                        mic_echo_guard_logged.insert(pid.clone(), true);
                                        st.log(
                                            "Anti-echo guard: muted mic stream until remote laptop installs Control Panel Virtual Mic or updates to v0.5.1+",
                                        );
                                    }
                                }
                            }
                            MicShareMode::AlwaysStream => {
                                let peer_list: Vec<(String, Sender<WireMsg>, u32)> = st
                                    .out_links
                                    .iter()
                                    .map(|(pid, l)| (pid.clone(), l.tx.clone(), l.peer_caps))
                                    .collect();
                                for (pid, tx, caps) in peer_list {
                                    if !peer_safe_from_speaker_echo(&pid, caps, &peer_diags) {
                                        if !mic_echo_guard_logged.get(&pid).copied().unwrap_or(false)
                                        {
                                            mic_echo_guard_logged.insert(pid, true);
                                            st.log(
                                                "Anti-echo guard: muted mic stream until remote laptop installs Control Panel Virtual Mic or updates to v0.5.1+",
                                            );
                                        }
                                        continue;
                                    }
                                    let sent_udp = if st.config.auto_direct_link
                                        && let Some(ref sock) = fast_udp
                                        && let Some(sess) = udp_sessions.get_mut(&pid)
                                        && let Some((fast_addr, _, _)) = sess.live_fast_target()
                                        && encode_fast_wire(
                                            &frame,
                                            &mut fast_wire_scratch,
                                            &mut fast_inner_scratch,
                                        )
                                        && sess
                                            .seal_datagram(&fast_inner_scratch, &mut fast_pkt_scratch)
                                    {
                                        sock.send_to(&fast_pkt_scratch, fast_addr).is_ok()
                                    } else {
                                        false
                                    };
                                    if !sent_udp {
                                        let _ = tx.send(frame.clone());
                                    }
                                }
                            }
                        }
                    }
                }
                InternalEvent::RadiosState {
                    ble,
                    wfd,
                    ssid,
                    wfd_ips: next_ips,
                    wfd_remotes,
                    wfd_status,
                } => {
                    dirty = true;
                    let ips_changed = next_ips != wfd_ips;
                    ble_radio_active = ble;
                    wfd_radio_active = wfd;
                    wfd_ssid = ssid;
                    wfd_status_text = wfd_status;
                    wfd_ips = next_ips;
                    let mut st = shared.lock().unwrap();
                    if !wfd_remotes.is_empty() {
                        sync_udp_sessions(&st, &mut udp_sessions);
                        let own_ips: Vec<String> = if enable_live_io {
                            direct_radio::enumerate_local_candidate_ips(&wfd_ips)
                                .into_iter()
                                .map(|(ip, _)| ip)
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let peer_matches: Vec<(String, String, String)> = st
                            .config
                            .peers
                            .iter()
                            .filter_map(|p| {
                                let pname = p.name.to_ascii_lowercase();
                                wfd_remotes.iter().find_map(|(rname, rip)| {
                                    let rn = rname.to_ascii_lowercase();
                                    let hit = !pname.is_empty()
                                        && !rn.is_empty()
                                        && (rn == pname || rn.contains(&pname) || pname.contains(&rn));
                                    hit.then(|| (p.id.clone(), p.host.clone(), rip.clone()))
                                })
                            })
                            .collect();
                        for (pid, fallback_host, rip) in peer_matches {
                            let entry = st.peer_paths.entry(pid.clone()).or_default();
                            if !entry.iter().any(|(ip, _)| ip == &rip) {
                                entry.push((rip.clone(), "wfd".into()));
                            }
                            if let Some(sess) = udp_sessions.get_mut(&pid) {
                                let udp_port = sess
                                    .candidates
                                    .first()
                                    .map(|(sa, _, _, _)| sa.port())
                                    .filter(|&p| p > 0)
                                    .unwrap_or(fast_udp_port);
                                sess.update_candidates(
                                    udp_port,
                                    &[(rip, "wfd".into())],
                                    &fallback_host,
                                    &own_ips,
                                    fast_udp_port,
                                );
                                if st.config.auto_direct_link
                                    && let Some(ref sock) = fast_udp
                                {
                                    send_session_probes(
                                        sock,
                                        sess,
                                        qpc_origin.elapsed().as_micros() as u64,
                                        &mut fast_pkt_scratch,
                                    );
                                }
                            }
                        }
                    }
                    if ips_changed && fast_udp_port > 0 && st.config.auto_direct_link {
                        let offer = build_direct_offer(
                            fast_udp_port,
                            enable_live_io,
                            &wfd_ips,
                            &wfd_ssid,
                        );
                        for l in st.out_links.values() {
                            let _ = l.tx.send(offer.clone());
                        }
                        for l in st.in_links.values() {
                            let _ = l.tx.send(offer.clone());
                        }
                    }
                }
                InternalEvent::BleSighting(sight) => {
                    let mut st = shared.lock().unwrap();
                    if st.config.ble_discovery {
                        dirty = true;
                        // Auto-heal unpinned paired laptop IPs over Bluetooth LE even across AP-isolated Wi-Fi!
                        let mut healed = false;
                        if !sight.host_ipv4.is_empty() {
                            let linked_ids: Vec<String> = st.out_links.keys().cloned().collect();
                            for p in &mut st.config.peers {
                                if machine_short_id(&p.id) == sight.short_id
                                    && !p.host_pinned
                                    && !linked_ids.contains(&p.id)
                                    && p.host != sight.host_ipv4
                                {
                                    p.host = sight.host_ipv4.clone();
                                    if sight.port > 0 {
                                        p.port = sight.port;
                                    }
                                    healed = true;
                                }
                            }
                        }
                        if healed {
                            let _ = st.config.save_to(&st.settings_path);
                        }
                        let already_paired = st
                            .config
                            .peers
                            .iter()
                            .any(|p| machine_short_id(&p.id) == sight.short_id);
                        if !already_paired && !sight.host_ipv4.is_empty() {
                            let key = format!(
                                "ble-{:02x}{:02x}{:02x}{:02x}",
                                sight.short_id[0],
                                sight.short_id[1],
                                sight.short_id[2],
                                sight.short_id[3]
                            );
                            st.nearby.insert(
                                key,
                                NearbyRecord {
                                    name: sight.short_name,
                                    host: sight.host_ipv4,
                                    port: if sight.port > 0 {
                                        sight.port
                                    } else {
                                        config::DEFAULT_PORT
                                    },
                                    pair_id: sight.pairing_active.then(|| String::new()),
                                    machine_id: None,
                                    via_ble: true,
                                    wfd_active: sight.wfd_active,
                                    rssi_dbm: Some(sight.rssi_dbm),
                                    seen_at: Instant::now(),
                                },
                            );
                        }
                    }
                }
                InternalEvent::UdpFastPacket { src, data } => {
                    if data.len() >= 48 {
                        let mut st = shared.lock().unwrap();
                        sync_udp_sessions(&st, &mut udp_sessions);
                        let key_id: [u8; 16] = data[4..20].try_into().unwrap();
                        let sender_short: [u8; 4] = data[20..24].try_into().unwrap();
                        let matched_pid = udp_sessions
                            .iter()
                            .find(|(_, s)| crypto::constant_time_eq(&s.key_id, &key_id))
                            .map(|(pid, _)| pid.clone());

                        if let Some(peer_id) = matched_pid
                            && let Some(sess) = udp_sessions.get_mut(&peer_id)
                            && let Some(plain) = sess.open_datagram(&data, sender_short)
                            && let Some(decoded) = decode_fast_inner(&plain)
                        {
                            match decoded {
                                DecodedFastPacket::Probe { sent_us, kind } => {
                                    if st.config.auto_direct_link
                                        && let Some(ref sock) = fast_udp
                                    {
                                        let pong = encode_fast_pong(sent_us, kind);
                                        if sess.seal_datagram(&pong, &mut fast_pkt_scratch) {
                                            let _ = sock.send_to(&fast_pkt_scratch, src);
                                        }
                                    }
                                }
                                DecodedFastPacket::Pong { sent_us, kind } => {
                                    let now_us = qpc_origin.elapsed().as_micros() as u64;
                                    let rtt_us = now_us.saturating_sub(sent_us).max(50);
                                    // Drop stale sleep/wake pongs (> 1.5 s) so a laptop wake cycle never
                                    // poisons RTT with 56,000 ms spikes or logs spurious upgrades.
                                    if rtt_us <= 1_500_000 {
                                        let prev_kind = sess.active_fast_path.map(|x| x.1);
                                        sess.record_pong(src, kind, rtt_us);
                                        if let Some((_, best_kind, best_rtt)) = sess.active_fast_path {
                                            if let Some(l) = st.out_links.get_mut(&peer_id) {
                                                let old = l.rtt_us.unwrap_or(0);
                                                l.rtt_us = Some(best_rtt);
                                                if prev_kind != Some(best_kind)
                                                    || best_rtt.abs_diff(old) >= 200
                                                {
                                                    dirty = true;
                                                }
                                            }
                                            if prev_kind != Some(best_kind) {
                                                let peer_name = st
                                                    .config
                                                    .peers
                                                    .iter()
                                                    .find(|p| p.id == peer_id)
                                                    .map(|p| p.display_name().to_string())
                                                    .unwrap_or_else(|| "peer".into());
                                                st.log(format!(
                                                    "Fast-lane active: {} ({:.2} ms to {peer_name})",
                                                    best_kind.badge_label(),
                                                    best_rtt as f32 / 1000.0
                                                ));
                                            }
                                        }
                                    }
                                    if st.driving_peer.as_deref() == Some(peer_id.as_str()) {
                                        capture_ctl.touch_heartbeat();
                                    }
                                }
                                DecodedFastPacket::Wire(msg) => {
                                    if matches!(msg, WireMsg::MouseMove { .. })
                                        && let Some(ref mut ole) = rx_ole_drag
                                    {
                                        ole.touch();
                                    }
                                    handle_inbound_peer_msg(
                                        &mut st,
                                        &peer_id,
                                        msg,
                                        &driver,
                                        &cached_monitors,
                                        local_dpi_cache.0,
                                        &mut driven_edge,
                                        &mut highest_in_seq,
                                        &mut last_ack_sent,
                                        &clipboard_worker,
                                        &ev_tx,
                                        &mut mic_rx,
                                        &mut mic_rx_last_attempt,
                                        &mut speaker_rx,
                                        &mut speaker_rx_last_attempt,
                                        &mut rx_live_drag,
                                        enable_live_io,
                                    );
                                }
                            }
                        }
                    }
                }
                InternalEvent::ClipboardCaptured {
                    peer_id,
                    payload,
                    via_inbound,
                } => {
                    let mut st = shared.lock().unwrap();
                    let prev = st.last_clipboard_hash_by_peer.get(&peer_id).copied();
                    if prev != Some(payload.hash) {
                        st.last_clipboard_hash_by_peer
                            .insert(peer_id.clone(), payload.hash);
                        let msg = WireMsg::Clipboard {
                            hash: payload.hash,
                            text: payload.text,
                            image_zlib_b64: payload.image_b64,
                            image_file_b64: payload.image_file_b64,
                            width: payload.width,
                            height: payload.height,
                        };
                        if via_inbound {
                            if let Some(in_l) = st.in_links.get(&peer_id) {
                                let _ = in_l.tx.send(msg);
                            }
                        } else if let Some(out_l) = st.out_links.get(&peer_id) {
                            let _ = out_l.tx.send(msg);
                        }
                    }
                }
                InternalEvent::InLinkMsg {
                    peer_id,
                    msg: WireMsg::MouseMove {
                        mut seq,
                        mut dx,
                        mut dy,
                    },
                } => {
                    // Micro-coalesce up to 8 queued MouseMove packets from the same burst so high-polling
                    // (1000Hz–8000Hz) gaming mice never lag behind the hand while preserving natural ballistics!
                    let mut merged = 1usize;
                    while merged < 8 {
                        match ev_rx.try_recv() {
                            Ok(InternalEvent::InLinkMsg {
                                peer_id: ref p2,
                                msg:
                                    WireMsg::MouseMove {
                                        seq: s2,
                                        dx: dx2,
                                        dy: dy2,
                                    },
                            }) if p2 == &peer_id => {
                                seq = seq.max(s2);
                                dx += dx2;
                                dy += dy2;
                                merged += 1;
                            }
                            Ok(other) => {
                                pending_ev = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    if let Some(ref mut ole) = rx_ole_drag {
                        ole.touch();
                    }
                    let mut st = shared.lock().unwrap();
                    handle_inbound_peer_msg(
                        &mut st,
                        &peer_id,
                        WireMsg::MouseMove { seq, dx, dy },
                        &driver,
                        &cached_monitors,
                        local_dpi_cache.0,
                        &mut driven_edge,
                        &mut highest_in_seq,
                        &mut last_ack_sent,
                        &clipboard_worker,
                        &ev_tx,
                        &mut mic_rx,
                        &mut mic_rx_last_attempt,
                        &mut speaker_rx,
                        &mut speaker_rx_last_attempt,
                        &mut rx_live_drag,
                        enable_live_io,
                    );
                }
                other_ev => {
                    let mut st = shared.lock().unwrap();
                    match other_ev {
                        InternalEvent::BeaconSeen { from_ip, beacon } => {
                            dirty = true;
                            let key = beacon
                                .machine_id
                                .clone()
                                .unwrap_or_else(|| format!("{from_ip}:{}", beacon.port));
                            if let Some(mid) = &beacon.machine_id {
                                let not_linked = !st.out_links.contains_key(mid);
                                if not_linked
                                    && let Some(peer) = st
                                        .config
                                        .peers
                                        .iter_mut()
                                        .find(|p| &p.id == mid && !p.host_pinned)
                                    && peer.host != from_ip
                                {
                                    peer.host = from_ip.clone();
                                    let _ = st.config.save_to(&st.settings_path);
                                }
                                // Learn every address a paired laptop beacons from (USB-C link-local,
                                // Ethernet, Wi-Fi) so failover dialing can use them instantly.
                                if st.config.peers.iter().any(|p| &p.id == mid) {
                                    let tag = infer_remote_tag(&from_ip, &cached_ifaces);
                                    let entry = st.peer_paths.entry(mid.clone()).or_default();
                                    if !entry.iter().any(|(ip, _)| ip == &from_ip) {
                                        entry.push((from_ip.clone(), tag.to_string()));
                                        entry.sort_by_key(|(_, t)| {
                                            DirectPathKind::from_tag(t).priority_rank()
                                        });
                                        entry.truncate(8);
                                    }
                                }
                            }
                            let existing_ble = st.nearby.get(&key).map(|r| (r.via_ble, r.wfd_active, r.rssi_dbm));
                            st.nearby.insert(
                                key,
                                NearbyRecord {
                                    name: beacon.name,
                                    host: from_ip,
                                    port: beacon.port,
                                    pair_id: beacon.pair_id,
                                    machine_id: beacon.machine_id,
                                    via_ble: existing_ble.is_some_and(|x| x.0),
                                    wfd_active: existing_ble.is_some_and(|x| x.1),
                                    rssi_dbm: existing_ble.and_then(|x| x.2),
                                    seen_at: Instant::now(),
                                },
                            );
                        }
                        InternalEvent::PairCompleted { mut peer, as_host } => {
                            dirty = true;
                            zones_dirty = true;
                            st.pair_host = None;
                            let my_id = st.config.machine_id.clone();
                            if peer.side.is_some() && peer.side_by.is_empty() {
                                peer.side_by = my_id;
                            }
                            let peer_name = peer.name.clone();
                            let peer_side = peer.side;
                            if let Some(existing) =
                                st.config.peers.iter_mut().find(|p| p.id == peer.id)
                            {
                                let keep_side = existing.side.or(peer.side);
                                *existing = peer;
                                existing.side = keep_side;
                            } else {
                                st.config.peers.push(peer);
                            }
                            st.config.normalize();
                            let _ = st.config.save_to(&st.settings_path);
                            let side_msg = peer_side
                                .map(|s| format!(" on {} edge", s.title()))
                                .unwrap_or_default();
                            let summary = format!("Paired with {peer_name}{side_msg}");
                            st.pair_notice = Some((true, summary.clone(), Instant::now()));
                            st.log(if as_host {
                                format!("{summary} (hosted code)")
                            } else {
                                summary
                            });
                        }
                        InternalEvent::PairFailed(err) => {
                            dirty = true;
                            st.pair_host = None;
                            st.pair_notice = Some((false, err.clone(), Instant::now()));
                            st.log(format!("Pairing failed: {err}"));
                        }
                        InternalEvent::OutLinkUp {
                            conn_id,
                            peer_id,
                            name,
                            accepts,
                            monitors,
                            paired_ids,
                            peer_caps,
                            tx,
                            via_ip,
                            via_tag,
                            ctl,
                        } => {
                            dirty = true;
                            zones_dirty = true;
                            if let Some(p) = st.config.peers.iter_mut().find(|p| p.id == peer_id) {
                                p.name = name.clone();
                                p.paired_with = paired_ids;
                            }
                            if let Some(sess) = udp_sessions.get_mut(&peer_id) {
                                sess.reset_rx_window();
                            }
                            if st.config.auto_direct_link && fast_udp_port > 0 {
                                let _ = tx.send(build_direct_offer(
                                    fast_udp_port,
                                    enable_live_io,
                                    &wfd_ips,
                                    &wfd_ssid,
                                ));
                            }
                            // Re-sync active speaker streaming on reconnect so the receiver always
                            // stays ready to play this laptop's audio without split-brain.
                            if (peer_caps & PROTO_CAPS_V010_SPEAKER) != 0
                                && st.config.speaker_share_mode == SpeakerShareMode::StreamToPeer
                            {
                                let _ = tx.send(WireMsg::RequestRemoteSpeaker {
                                    ask_peer_to_stream: false,
                                    stream_to_peer: true,
                                });
                            }
                            let via_kind = DirectPathKind::from_tag(&via_tag);
                            let via_label = via_kind.badge_label();
                            if matches!(via_kind, DirectPathKind::UdpLanVo | DirectPathKind::TcpLan)
                                && st.config.transport_preference != crate::config::TransportPreference::Wifi
                                && st
                                    .last_link_migration
                                    .get(&peer_id)
                                    .is_some_and(|nb| Instant::now() < *nb)
                            {
                                // Upgrade attempt fell back to router Wi-Fi: back off for 5 minutes.
                                st.last_link_migration
                                    .insert(peer_id.clone(), Instant::now() + Duration::from_secs(300));
                            }
                            let prev_same_link = st
                                .out_links
                                .get(&peer_id)
                                .is_some_and(|old| old.via_ip == via_ip && old.via_tag == via_tag);
                            if let Some(old_link) = st.out_links.insert(
                                peer_id.clone(),
                                OutLinkEntry {
                                    conn_id,
                                    tx,
                                    accepts,
                                    rtt_us: None,
                                    monitors,
                                    peer_caps,
                                    via_ip: via_ip.clone(),
                                    via_tag,
                                    ctl,
                                },
                            ) && let Some(old_ctl) = old_link.ctl
                            {
                                let _ = old_ctl.shutdown(std::net::Shutdown::Both);
                            }
                            sync_udp_sessions(&st, &mut udp_sessions);
                            if !prev_same_link {
                                st.log(format!(
                                    "Connected to {name} via {via_label} ({via_ip})"
                                ));
                            }
                            refresh_driven_reach(&mut st, local_dpi_cache.0);
                        }
                        InternalEvent::OutLinkDown {
                            conn_id,
                            peer_id,
                            reason,
                        } => {
                            let is_active = match (conn_id, st.out_links.get(&peer_id)) {
                                (Some(cid), Some(cur)) => cur.conn_id == cid,
                                _ => false,
                            };
                            if is_active {
                                dirty = true;
                                zones_dirty = true;
                                if tx_live_drag
                                    .as_ref()
                                    .is_some_and(|(pid, _, _, _)| pid == &peer_id)
                                    && let Some((_, _, cflag, _)) = tx_live_drag.take()
                                {
                                    cflag.store(true, Ordering::Relaxed);
                                }
                                st.out_links.remove(&peer_id);
                                if st.driving_peer.as_deref() == Some(peer_id.as_str()) {
                                    end_driving(&mut st, &capture_ctl);
                                    local_edge.arm_arrival_grace(Instant::now());
                                    st.log(format!(
                                        "Active remote link dropped ({reason}) — input returned home"
                                    ));
                                }
                                refresh_driven_reach(&mut st, local_dpi_cache.0);
                            }
                        }
                        InternalEvent::OutLinkMsg { peer_id, msg } => match msg {
                            WireMsg::Pong { sent_us, .. } => {
                                let now_us = monotonic_ms() * 1000;
                                let rtt = now_us.saturating_sub(sent_us);
                                let fast_live = udp_sessions
                                    .get_mut(&peer_id)
                                    .and_then(|s| s.live_fast_target())
                                    .is_some();
                                if !fast_live
                                    && let Some(l) = st.out_links.get_mut(&peer_id)
                                {
                                    let prev = l.rtt_us.unwrap_or(0);
                                    l.rtt_us = Some(rtt);
                                    if rtt.abs_diff(prev) >= 250 {
                                        dirty = true;
                                    }
                                }
                                if st.driving_peer.as_deref() == Some(peer_id.as_str()) {
                                    capture_ctl.touch_heartbeat();
                                }
                            }
                            WireMsg::DirectLinkOffer {
                                udp_port,
                                candidates,
                                wfd_ssid: _peer_wfd_ssid,
                            } => {
                                sync_udp_sessions(&st, &mut udp_sessions);
                                remember_peer_paths(&mut st, &peer_id, &candidates);
                                let (fallback_host, peer_hostname) = st
                                    .config
                                    .peers
                                    .iter()
                                    .find(|p| p.id == peer_id)
                                    .map(|p| (p.host.clone(), p.name.clone()))
                                    .unwrap_or_default();
                                let has_cable_candidate = candidates
                                    .iter()
                                    .any(|(_, t)| DirectPathKind::from_tag(t).is_cable());
                                let should_init_wfd = st.config.machine_id < peer_id
                                    || st.config.transport_preference
                                        == crate::config::TransportPreference::WifiDirect;
                                if enable_live_io
                                    && st.config.auto_direct_link
                                    && should_init_wfd
                                    && !has_cable_candidate
                                    && !peer_hostname.is_empty()
                                {
                                    let _ = wfd_assoc_tx.send((peer_hostname, false));
                                }
                                if let Some(sess) = udp_sessions.get_mut(&peer_id) {
                                    let own_ips: Vec<String> = if enable_live_io {
                                        direct_radio::enumerate_local_candidate_ips(&wfd_ips)
                                            .into_iter()
                                            .map(|(ip, _)| ip)
                                            .collect()
                                    } else {
                                        Vec::new()
                                    };
                                    sess.update_candidates(
                                        udp_port,
                                        &candidates,
                                        &fallback_host,
                                        &own_ips,
                                        fast_udp_port,
                                    );
                                    if st.config.auto_direct_link
                                        && let Some(ref sock) = fast_udp
                                    {
                                        send_session_probes(
                                            sock,
                                            sess,
                                            qpc_origin.elapsed().as_micros() as u64,
                                            &mut fast_pkt_scratch,
                                        );
                                    }
                                }
                            }
                            WireMsg::Ack { .. } => {
                                if st.driving_peer.as_deref() == Some(peer_id.as_str()) {
                                    capture_ctl.touch_heartbeat();
                                }
                            }
                            WireMsg::Accept { route } => {
                                if st.driving_peer.as_deref() == Some(peer_id.as_str())
                                    && route == st.route_counter
                                {
                                    capture_ctl.touch_heartbeat();
                                }
                            }
                            WireMsg::Refuse { route, reason } => {
                                if st.driving_peer.as_deref() == Some(peer_id.as_str())
                                    && route == st.route_counter
                                {
                                    dirty = true;
                                    end_driving(&mut st, &capture_ctl);
                                    local_edge.arm_arrival_grace(Instant::now());
                                    st.log(format!("Remote laptop refused focus ({reason})"));
                                }
                            }
                            WireMsg::AcceptsUpdate { accepts } => {
                                dirty = true;
                                zones_dirty = true;
                                if let Some(l) = st.out_links.get_mut(&peer_id) {
                                    l.accepts = accepts;
                                }
                                if !accepts && st.driving_peer.as_deref() == Some(peer_id.as_str())
                                {
                                    end_driving(&mut st, &capture_ctl);
                                }
                                refresh_driven_reach(&mut st, local_dpi_cache.0);
                            }
                            WireMsg::MonitorsUpdate { monitors } => {
                                dirty = true;
                                if let Some(l) = st.out_links.get_mut(&peer_id) {
                                    l.monitors = monitors;
                                }
                            }
                            WireMsg::Arrangement {
                                side_facing_you,
                                set_at,
                                by,
                                paired_ids,
                            } => {
                                dirty = true;
                                zones_dirty = true;
                                apply_incoming_arrangement(
                                    &mut st,
                                    &peer_id,
                                    side_facing_you,
                                    set_at,
                                    &by,
                                    paired_ids,
                                );
                            }
                            WireMsg::Clipboard {
                                hash,
                                text,
                                image_zlib_b64,
                                image_file_b64,
                                width,
                                height,
                            } => {
                                if st.config.clipboard_sync {
                                    st.last_clipboard_hash_by_peer.insert(peer_id.clone(), hash);
                                    clipboard_worker.apply_async(ClipboardPayload {
                                        hash,
                                        text,
                                        image_b64: image_zlib_b64,
                                        image_file_b64,
                                        width,
                                        height,
                                    });
                                }
                            }
                            WireMsg::AudioFrame {
                                sample_rate,
                                samples,
                            } => {
                                if enable_live_io
                                    && st.config.allow_remote_mic
                                    && !st.config.paused
                                    && st.config.mic_share_mode == MicShareMode::Off
                                {
                                    route_incoming_audio(
                                        &st.config.mic_output_target,
                                        sample_rate,
                                        &samples,
                                        &mut mic_rx,
                                        &mut mic_rx_last_attempt,
                                    );
                                }
                            }
                            WireMsg::SpeakerFrame {
                                sample_rate,
                                channels,
                                samples,
                                ..
                            } => {
                                if enable_live_io
                                    && st.config.allow_remote_speaker
                                    && !st.config.paused
                                    && st.config.speaker_share_mode == SpeakerShareMode::Off
                                    && st.config.speaker_receive_from_peer.as_deref()
                                        == Some(peer_id.as_str())
                                {
                                    route_incoming_speaker(
                                        &st.config.speaker_output_target,
                                        st.config.speaker_rx_gain_pct,
                                        sample_rate,
                                        channels,
                                        &samples,
                                        &mut speaker_rx,
                                        &mut speaker_rx_last_attempt,
                                    );
                                }
                            }
                            WireMsg::Switch {
                                next,
                                arrival_side,
                                offset,
                                ..
                            } => {
                                if st.driving_peer.as_deref() == Some(peer_id.as_str()) {
                                    dirty = true;
                                    if next == st.config.machine_id {
                                        cancel_tx_live_drag(&st, &mut tx_live_drag);
                                        end_driving(&mut st, &capture_ctl);
                                        if let Some(arr) = arrival_side {
                                            let (lx, ly) =
                                                landing_position(&cached_monitors, arr, offset);
                                            driver.set_cursor_pos(lx, ly);
                                            let mon =
                                                active_edge_monitor(&cached_monitors, (lx, ly), arr);
                                            if st.config.edge_glow {
                                                st.glow =
                                                    Some((arr, mon, 1.0, true, Instant::now()));
                                            }
                                        }
                                        local_edge.arm_arrival_grace(Instant::now());
                                    } else {
                                        let can_hop =
                                            st.out_links.get(&next).is_some_and(|l| l.accepts);
                                        if can_hop {
                                            let chained_drag = tx_live_drag
                                                .as_ref()
                                                .map(|(_, _, _, paths)| paths.clone());
                                            cancel_tx_live_drag(&st, &mut tx_live_drag);
                                            let new_route = st.route_counter + 1;
                                            if let Some(old_link) = st.out_links.get(&peer_id) {
                                                let _ = old_link.tx.send(WireMsg::Focus {
                                                    route: new_route,
                                                    target: next.clone(),
                                                    arrival_side: None,
                                                    offset: 0.5,
                                                    resistance_px: st.config.resistance_px,
                                                    owner_dpi: local_dpi_cache.0,
                                                    reach: Vec::new(),
                                                });
                                            }
                                            st.driving_peer = None;
                                            start_driving_peer(
                                                &mut st,
                                                &next,
                                                arrival_side,
                                                offset,
                                                local_dpi_cache.0,
                                                &capture_ctl,
                                                &clipboard_worker,
                                                &ev_tx,
                                                enable_live_io,
                                            );
                                            if let Some(paths) = chained_drag
                                                && let Some(nlink) = st.out_links.get(&next)
                                            {
                                                let out_tx = nlink.tx.clone();
                                                let caps = nlink.peer_caps;
                                                let pname = st
                                                    .config
                                                    .peers
                                                    .iter()
                                                    .find(|p| p.id == next)
                                                    .map(|p| p.display_name().to_string())
                                                    .unwrap_or_else(|| "Remote Laptop".into());
                                                let my_name = st.config.machine_name.clone();
                                                let tid = beam_id_counter;
                                                beam_id_counter = beam_id_counter.wrapping_add(1);
                                                let peer_v050 = (caps & PROTO_CAPS_V050) != 0;
                                                let cflag = Arc::new(AtomicBool::new(false));
                                                spawn_beam_sender(
                                                    tid,
                                                    pname,
                                                    my_name,
                                                    paths.clone(),
                                                    false,
                                                    peer_v050,
                                                    false,
                                                    Arc::clone(&cflag),
                                                    out_tx,
                                                    ev_tx.clone(),
                                                );
                                                if peer_v050 {
                                                    tx_live_drag =
                                                        Some((next, tid, cflag, paths));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            WireMsg::RequestPeerMic { mode } => {
                                // A peer may turn this laptop's mic on only if this laptop allows it (privacy).
                                let allowed = st.config.allow_peer_start_mic.unwrap_or(false);
                                if crate::privacy::peer_may_change(allowed, mode != MicShareMode::Off) {
                                    st.config.mic_share_mode = mode;
                                    let _ = st.config.save_to(&st.settings_path);
                                    st.log(format!(
                                        "Remote laptop requested microphone sharing ({})",
                                        mode.as_str()
                                    ));
                                } else {
                                    st.log("Refused a paired laptop's request to turn on this laptop's microphone (allow it under Mouse, Audio & Camera)");
                                }
                                dirty = true;
                            }
                            WireMsg::RequestRemoteCam {
                                enable,
                                receive_from_sender,
                            } => {
                                // A peer may turn this laptop's webcam on only if this laptop allows it (privacy).
                                if enable
                                    && !crate::privacy::peer_may_change(
                                        st.config.allow_peer_start_cam.unwrap_or(false),
                                        true,
                                    )
                                {
                                    st.log("Refused a paired laptop's request to turn on this laptop's webcam (allow it under Mouse, Audio & Camera)");
                                    dirty = true;
                                } else {
                                    st.config.cam_share_mode = if enable {
                                        CamShareMode::OnDemand
                                    } else {
                                        CamShareMode::Off
                                    };
                                    if enable {
                                        st.config.cam_receive_from_peer = None;
                                    } else {
                                        if cam_remote_demand
                                            .as_ref()
                                            .is_some_and(|(pid, _)| pid == &peer_id)
                                        {
                                            cam_remote_demand = None;
                                        }
                                        if receive_from_sender && st.config.allow_remote_cam {
                                            st.config.cam_receive_from_peer = Some(peer_id.clone());
                                            cam_vcam_last_try = Instant::now() - Duration::from_secs(10);
                                            cam_error.clear();
                                        } else if !receive_from_sender
                                            && st.config.cam_receive_from_peer.as_deref()
                                                == Some(peer_id.as_str())
                                        {
                                            st.config.cam_receive_from_peer = None;
                                        }
                                    }
                                    let _ = st.config.save_to(&st.settings_path);
                                    st.log(if enable {
                                        "Remote laptop enabled on-demand webcam sharing (LED stays off until an app opens it)"
                                    } else if receive_from_sender {
                                        "Remote laptop offered its webcam — exposing WinGlide Camera on this laptop"
                                    } else {
                                        "Remote laptop disabled webcam sharing"
                                    });
                                    dirty = true;
                                }
                            }
                            WireMsg::CameraDemand { active, .. } => {
                                if active {
                                    let was_active = cam_remote_demand
                                        .as_ref()
                                        .is_some_and(|(pid, _)| pid == &peer_id);
                                    cam_remote_demand = Some((peer_id.clone(), Instant::now()));
                                    if !was_active {
                                        dirty = true;
                                    }
                                } else if cam_remote_demand
                                    .as_ref()
                                    .is_some_and(|(pid, _)| pid == &peer_id)
                                {
                                    cam_remote_demand = None;
                                    dirty = true;
                                }
                            }
                            WireMsg::CameraFrame { jpeg, .. } => {
                                if enable_live_io && st.config.cam_receive_from_peer.is_some() {
                                    let (lock, cvar) = &*cam_rx_slot;
                                    if let Ok(mut g) = lock.lock() {
                                        *g = Some(jpeg);
                                        cvar.notify_one();
                                    }
                                }
                            }
                            WireMsg::RequestRemoteSpeaker {
                                ask_peer_to_stream,
                                stream_to_peer,
                            } => {
                                if ask_peer_to_stream {
                                    st.config.speaker_share_mode = SpeakerShareMode::StreamToPeer;
                                    st.config.speaker_receive_from_peer = None;
                                    drop_speaker_rx_async(&mut speaker_rx);
                                    speaker_tx_last_try = Instant::now() - Duration::from_secs(10);
                                    speaker_error.clear();
                                    st.log("Remote laptop shared its attached speaker — streaming 48 kHz stereo audio");
                                } else if stream_to_peer && st.config.allow_remote_speaker {
                                    let changed = st.config.speaker_receive_from_peer.as_deref()
                                        != Some(peer_id.as_str());
                                    st.config.speaker_share_mode = SpeakerShareMode::Off;
                                    st.config.speaker_receive_from_peer = Some(peer_id.clone());
                                    speaker_tx = None;
                                    if changed {
                                        speaker_rx_last_attempt = None;
                                    }
                                    speaker_error.clear();
                                    st.log("Remote laptop is playing its audio through this laptop's attached speaker");
                                } else {
                                    st.config.speaker_share_mode = SpeakerShareMode::Off;
                                    if st.config.speaker_receive_from_peer.as_deref()
                                        == Some(peer_id.as_str())
                                    {
                                        st.config.speaker_receive_from_peer = None;
                                    }
                                    speaker_tx = None;
                                    drop_speaker_rx_async(&mut speaker_rx);
                                    st.log("Remote laptop turned off shared speaker");
                                }
                                let _ = st.config.save_to(&st.settings_path);
                                dirty = true;
                            }
                            WireMsg::SetRemoteDevice { kind, device } => {
                                match kind.as_str() {
                                    "speaker" => {
                                        st.config.speaker_output_target = device.clone();
                                        speaker_rx_last_attempt = None;
                                        st.log(format!("Remote laptop selected output speaker: {device}"));
                                    }
                                    "mic" => {
                                        st.config.mic_input_source = device.clone();
                                        st.log(format!("Remote laptop selected microphone: {device}"));
                                    }
                                    "cam" => {
                                        st.config.cam_input_source = device.clone();
                                        st.log(format!("Remote laptop selected webcam: {device}"));
                                    }
                                    _ => {}
                                }
                                let _ = st.config.save_to(&st.settings_path);
                                last_diag_broadcast = Instant::now() - Duration::from_secs(10);
                                dirty = true;
                            }
                            WireMsg::PeerDiag { report } => {
                                record_peer_diag(&st, &peer_id, report, &mut peer_diags);
                                dirty = true;
                            }
                            WireMsg::RemoteAudioAction { action } => {
                                if action == "unmute_speaker" {
                                    drop(speaker_tx.take());
                                    speaker_tx_peer_lost_at = None;
                                    if st.config.speaker_share_mode != SpeakerShareMode::Off {
                                        st.config.speaker_share_mode = SpeakerShareMode::Off;
                                        let _ = st.config.save_to(&st.settings_path);
                                        notify_peers_speaker_stopped(&st);
                                    }
                                } else if action == "repair_audio" {
                                    drop(mic_rx.take());
                                    mic_rx_last_attempt = None;
                                }
                                st.log(format!("Remote laptop requested audio action '{action}'"));
                                spawn_local_audio_action(&action, &ev_tx, true);
                                dirty = true;
                            }
                            WireMsg::ReloadApp => {
                                st.log("Connected laptop requested reload — restarting WinGlide…");
                                drop(st);
                                shutdown.store(true, Ordering::SeqCst);
                                drop(speaker_tx.take()); drop(cam_tx.take());
                                capture_ctl.set_redirecting(false);
                                driver.release_all_injected();
                                config::spawn_self_restart(true);
                                std::process::exit(0);
                            }
                            _ => {}
                        },
                        InternalEvent::InLinkUp {
                            conn_id,
                            peer_id,
                            name,
                            host_ip,
                            port,
                            paired_ids,
                            peer_caps,
                            tx,
                            ..
                        } => {
                            dirty = true;
                            let mut saved = false;
                            if let Some(p) = st.config.peers.iter_mut().find(|p| p.id == peer_id) {
                                p.name = name;
                                p.paired_with = paired_ids;
                                if port > 0
                                    && !p.host_pinned
                                    && !host_ip.is_empty()
                                    && p.host != host_ip
                                {
                                    p.host = host_ip;
                                    saved = true;
                                }
                            }
                            if saved {
                                let _ = st.config.save_to(&st.settings_path);
                            }
                            if let Some(sess) = udp_sessions.get_mut(&peer_id) {
                                sess.reset_rx_window();
                            }
                            if st.config.auto_direct_link && fast_udp_port > 0 {
                                let _ = tx.send(build_direct_offer(
                                    fast_udp_port,
                                    enable_live_io,
                                    &wfd_ips,
                                    &wfd_ssid,
                                ));
                            }
                            if (peer_caps & PROTO_CAPS_V010_SPEAKER) != 0
                                && st.config.speaker_share_mode == SpeakerShareMode::StreamToPeer
                            {
                                let _ = tx.send(WireMsg::RequestRemoteSpeaker {
                                    ask_peer_to_stream: false,
                                    stream_to_peer: true,
                                });
                            }
                            st.in_links.insert(
                                peer_id,
                                InLinkEntry {
                                    conn_id,
                                    tx,
                                    peer_caps,
                                },
                            );
                            sync_udp_sessions(&st, &mut udp_sessions);
                        }
                        InternalEvent::InLinkDown { conn_id, peer_id } => {
                            if st
                                .in_links
                                .get(&peer_id)
                                .is_some_and(|e| e.conn_id == conn_id)
                            {
                                dirty = true;
                                st.in_links.remove(&peer_id);
                                beam_rx_hub.cancel_peer(&peer_id);
                                if rx_ole_drag
                                    .as_ref()
                                    .is_some_and(|o| o.peer_id == peer_id)
                                    && let Some(mut ole) = rx_ole_drag.take()
                                {
                                    ole.cancel();
                                }
                                rx_live_drag = None;
                                if st.driven_by.as_ref().is_some_and(|(id, _)| id == &peer_id) {
                                    end_driven(&mut st, &driver, false);
                                    st.log("Remote controller disconnected — released input");
                                }
                            }
                        }
                        InternalEvent::InLinkMsg { peer_id, msg } => {
                            match msg {
                                WireMsg::DirectLinkOffer {
                                    udp_port,
                                    candidates,
                                    wfd_ssid: _peer_wfd_ssid,
                                } => {
                                    sync_udp_sessions(&st, &mut udp_sessions);
                                    remember_peer_paths(&mut st, &peer_id, &candidates);
                                    let (fallback_host, peer_hostname) = st
                                        .config
                                        .peers
                                        .iter()
                                        .find(|p| p.id == peer_id)
                                        .map(|p| (p.host.clone(), p.name.clone()))
                                        .unwrap_or_default();
                                    let has_cable_candidate = candidates
                                        .iter()
                                        .any(|(_, t)| DirectPathKind::from_tag(t).is_cable());
                                    let should_init_wfd = st.config.machine_id < peer_id
                                        || st.config.transport_preference
                                            == crate::config::TransportPreference::WifiDirect;
                                    if enable_live_io
                                        && st.config.auto_direct_link
                                        && should_init_wfd
                                        && !has_cable_candidate
                                        && !peer_hostname.is_empty()
                                    {
                                        let _ = wfd_assoc_tx.send((peer_hostname, false));
                                    }
                                    if let Some(sess) = udp_sessions.get_mut(&peer_id) {
                                        let own_ips: Vec<String> = if enable_live_io {
                                            direct_radio::enumerate_local_candidate_ips(&wfd_ips)
                                                .into_iter()
                                                .map(|(ip, _)| ip)
                                                .collect()
                                        } else {
                                            Vec::new()
                                        };
                                        sess.update_candidates(
                                            udp_port,
                                            &candidates,
                                            &fallback_host,
                                            &own_ips,
                                            fast_udp_port,
                                        );
                                        if st.config.auto_direct_link
                                            && let Some(ref sock) = fast_udp
                                        {
                                            send_session_probes(
                                                sock,
                                                sess,
                                                qpc_origin.elapsed().as_micros() as u64,
                                                &mut fast_pkt_scratch,
                                            );
                                        }
                                    }
                                }
                                WireMsg::RequestPeerMic { mode } => {
                                    // A peer may turn this laptop's mic on only if this laptop allows it (privacy).
                                    let allowed = st.config.allow_peer_start_mic.unwrap_or(false);
                                    if crate::privacy::peer_may_change(allowed, mode != MicShareMode::Off) {
                                        st.config.mic_share_mode = mode;
                                        let _ = st.config.save_to(&st.settings_path);
                                        st.log(format!(
                                            "Remote laptop requested microphone sharing ({})",
                                            mode.as_str()
                                        ));
                                    } else {
                                        st.log("Refused a paired laptop's request to turn on this laptop's microphone (allow it under Mouse, Audio & Camera)");
                                    }
                                    dirty = true;
                                }
                                WireMsg::RequestRemoteCam {
                                    enable,
                                    receive_from_sender,
                                } => {
                                    // A peer may turn this laptop's webcam on only if this laptop allows it (privacy).
                                    if enable
                                        && !crate::privacy::peer_may_change(
                                            st.config.allow_peer_start_cam.unwrap_or(false),
                                            true,
                                        )
                                    {
                                        st.log("Refused a paired laptop's request to turn on this laptop's webcam (allow it under Mouse, Audio & Camera)");
                                        dirty = true;
                                    } else {
                                        st.config.cam_share_mode = if enable {
                                            CamShareMode::OnDemand
                                        } else {
                                            CamShareMode::Off
                                        };
                                        if enable {
                                            st.config.cam_receive_from_peer = None;
                                        } else {
                                            if cam_remote_demand
                                                .as_ref()
                                                .is_some_and(|(pid, _)| pid == &peer_id)
                                            {
                                                cam_remote_demand = None;
                                            }
                                            if receive_from_sender && st.config.allow_remote_cam {
                                                st.config.cam_receive_from_peer = Some(peer_id.clone());
                                                cam_vcam_last_try = Instant::now() - Duration::from_secs(10);
                                                cam_error.clear();
                                            } else if !receive_from_sender
                                                && st.config.cam_receive_from_peer.as_deref()
                                                    == Some(peer_id.as_str())
                                            {
                                                st.config.cam_receive_from_peer = None;
                                            }
                                        }
                                        let _ = st.config.save_to(&st.settings_path);
                                        st.log(if enable {
                                            "Remote laptop enabled on-demand webcam sharing (LED stays off until an app opens it)"
                                        } else if receive_from_sender {
                                            "Remote laptop offered its webcam — exposing WinGlide Camera on this laptop"
                                        } else {
                                            "Remote laptop disabled webcam sharing"
                                        });
                                        dirty = true;
                                    }
                                }
                                WireMsg::CameraDemand { active, .. } => {
                                    if active {
                                        let was_active = cam_remote_demand
                                            .as_ref()
                                            .is_some_and(|(pid, _)| pid == &peer_id);
                                        cam_remote_demand = Some((peer_id.clone(), Instant::now()));
                                        if !was_active {
                                            dirty = true;
                                        }
                                    } else if cam_remote_demand
                                        .as_ref()
                                        .is_some_and(|(pid, _)| pid == &peer_id)
                                    {
                                        cam_remote_demand = None;
                                        dirty = true;
                                    }
                                }
                                WireMsg::CameraFrame { jpeg, .. } => {
                                    if enable_live_io && st.config.cam_receive_from_peer.is_some() {
                                        let (lock, cvar) = &*cam_rx_slot;
                                        if let Ok(mut g) = lock.lock() {
                                            *g = Some(jpeg);
                                            cvar.notify_one();
                                        }
                                    }
                                }
                                WireMsg::RequestRemoteSpeaker {
                                    ask_peer_to_stream,
                                    stream_to_peer,
                                } => {
                                    if ask_peer_to_stream {
                                        st.config.speaker_share_mode =
                                            SpeakerShareMode::StreamToPeer;
                                        st.config.speaker_receive_from_peer = None;
                                        speaker_rx = None;
                                        speaker_tx_last_try =
                                            Instant::now() - Duration::from_secs(10);
                                        speaker_error.clear();
                                        st.log("Remote laptop shared its attached speaker — streaming 48 kHz stereo audio");
                                    } else if stream_to_peer && st.config.allow_remote_speaker {
                                        st.config.speaker_share_mode = SpeakerShareMode::Off;
                                        st.config.speaker_receive_from_peer = Some(peer_id.clone());
                                        speaker_tx = None;
                                        speaker_rx_last_attempt = None;
                                        speaker_error.clear();
                                        st.log("Remote laptop is playing its audio through this laptop's attached speaker");
                                    } else {
                                        st.config.speaker_share_mode = SpeakerShareMode::Off;
                                        if st.config.speaker_receive_from_peer.as_deref()
                                            == Some(peer_id.as_str())
                                        {
                                            st.config.speaker_receive_from_peer = None;
                                        }
                                        speaker_tx = None;
                                        speaker_rx = None;
                                        st.log("Remote laptop turned off shared speaker");
                                    }
                                    let _ = st.config.save_to(&st.settings_path);
                                    dirty = true;
                                }
                                WireMsg::SetRemoteDevice { kind, device } => {
                                    match kind.as_str() {
                                        "speaker" => {
                                            st.config.speaker_output_target = device.clone();
                                            speaker_rx_last_attempt = None;
                                            st.log(format!("Remote laptop selected output speaker: {device}"));
                                        }
                                        "mic" => {
                                            st.config.mic_input_source = device.clone();
                                            st.log(format!("Remote laptop selected microphone: {device}"));
                                        }
                                        "cam" => {
                                            st.config.cam_input_source = device.clone();
                                            st.log(format!("Remote laptop selected webcam: {device}"));
                                        }
                                        _ => {}
                                    }
                                    let _ = st.config.save_to(&st.settings_path);
                                    last_diag_broadcast = Instant::now() - Duration::from_secs(10);
                                    dirty = true;
                                }
                                WireMsg::PeerDiag { report } => {
                                    record_peer_diag(&st, &peer_id, report, &mut peer_diags);
                                    dirty = true;
                                }
                                WireMsg::RemoteAudioAction { action } => {
                                    if action == "unmute_speaker" {
                                        drop(speaker_tx.take());
                                        speaker_tx_peer_lost_at = None;
                                        if st.config.speaker_share_mode != SpeakerShareMode::Off {
                                            st.config.speaker_share_mode = SpeakerShareMode::Off;
                                            let _ = st.config.save_to(&st.settings_path);
                                            notify_peers_speaker_stopped(&st);
                                        }
                                    } else if action == "repair_audio" {
                                        drop(mic_rx.take());
                                        mic_rx_last_attempt = None;
                                    }
                                    st.log(format!("Remote laptop requested audio action '{action}'"));
                                    spawn_local_audio_action(&action, &ev_tx, true);
                                    dirty = true;
                                }
                                WireMsg::ReloadApp => {
                                    if let Some(mut ole) = rx_ole_drag.take() {
                                        ole.cancel();
                                    }
                                    st.log("Connected laptop requested reload — restarting WinGlide…");
                                    drop(st);
                                    shutdown.store(true, Ordering::SeqCst);
                                    drop(speaker_tx.take()); drop(cam_tx.take());
                                    capture_ctl.set_redirecting(false);
                                    driver.release_all_injected();
                                    config::spawn_self_restart(true);
                                    std::process::exit(0);
                                }
                                WireMsg::LiveDragEnter {
                                    transfer_id,
                                    from_name,
                                    title,
                                    file_count,
                                    total_bytes,
                                    is_folder,
                                    root_entries,
                                } => {
                                    if let Some(mut prev_ole) = rx_ole_drag.take() {
                                        prev_ole.cancel();
                                    }
                                    let cur = driver.cursor_pos();
                                    let fb = st
                                        .beam_dest_override
                                        .clone()
                                        .unwrap_or_else(|| {
                                            config::resolve_beam_destination_dir(st.config.beam_dest)
                                        });
                                    let (_, target_label) = if enable_live_io {
                                        let staged_roots = file_beam::prepare_live_drag_roots(
                                            transfer_id,
                                            &root_entries,
                                            &title,
                                            is_folder,
                                        );
                                        if !staged_roots.is_empty() {
                                            let tx_ole = ev_tx.clone();
                                            rx_ole_drag = Some(file_beam::OleLiveDragSession::start(
                                                peer_id.clone(),
                                                transfer_id,
                                                staged_roots,
                                                move |outcome| {
                                                    let _ = tx_ole
                                                        .send(InternalEvent::OleDragFinished(outcome));
                                                },
                                            ));
                                        }
                                        file_beam::resolve_drop_target_at(
                                            cur.0,
                                            cur.1,
                                            &fb,
                                            st.config.beam_dest.label(),
                                        )
                                    } else {
                                        (fb, st.config.beam_dest.label().to_string())
                                    };
                                    rx_live_drag = Some((
                                        LiveDragGhost {
                                            transfer_id,
                                            from_name,
                                            title,
                                            file_count,
                                            total_bytes,
                                            done_bytes: 0,
                                            is_folder,
                                            cursor_pos: cur,
                                            target_label,
                                            dropped_flash: false,
                                        },
                                        None,
                                        Instant::now(),
                                    ));
                                    dirty = true;
                                }
                                WireMsg::LiveDragDrop { transfer_id } => {
                                    let cur = driver.cursor_pos();
                                    if let Some(ref mut ole) = rx_ole_drag
                                        && ole.transfer_id == transfer_id
                                    {
                                        ole.touch();
                                        ole.drop_requested_at = Some(cur);
                                        if beam_rx_hub.is_stream_ready(&peer_id, transfer_id) {
                                            ole.trigger_drop(cur);
                                        } else {
                                            ole.drop_pending_at = Some(cur);
                                            ole.drop_pending_since = Some(Instant::now());
                                            if let Some((ref mut g, _, _)) = rx_live_drag
                                                && g.transfer_id == transfer_id
                                            {
                                                g.target_label = "Finishing transfer…".into();
                                            }
                                        }
                                        dirty = true;
                                        continue;
                                    }
                                    let fb = st
                                        .beam_dest_override
                                        .clone()
                                        .unwrap_or_else(|| {
                                            config::resolve_beam_destination_dir(st.config.beam_dest)
                                        });
                                    let (target_dir, target_label) = if enable_live_io {
                                        file_beam::resolve_drop_target_at(
                                            cur.0,
                                            cur.1,
                                            &fb,
                                            st.config.beam_dest.label(),
                                        )
                                    } else {
                                        (fb, st.config.beam_dest.label().to_string())
                                    };
                                    if let Some((done, committed, is_cb)) = beam_rx_hub
                                        .commit_live_drag_drop(&peer_id, transfer_id, target_dir)
                                    {
                                        active_beam = None;
                                        finalize_received_transfer(
                                            &mut st,
                                            &peer_id,
                                            done,
                                            committed,
                                            is_cb,
                                            enable_live_io,
                                            &mut recent_transfers,
                                            Some(&target_label),
                                        );
                                        if let Some((ref mut g, ref mut clear_at, _)) = rx_live_drag
                                            && g.transfer_id == transfer_id
                                        {
                                            g.done_bytes = g.total_bytes;
                                            g.dropped_flash = true;
                                            g.target_label = format!("Dropped into {target_label}");
                                            *clear_at =
                                                Some(Instant::now() + Duration::from_millis(280));
                                        }
                                    } else if let Some((ref mut g, ref mut clear_at, _)) =
                                        rx_live_drag
                                        && g.transfer_id == transfer_id
                                    {
                                        g.target_label = format!("Saving to {target_label}…");
                                        *clear_at =
                                            Some(Instant::now() + Duration::from_millis(900));
                                    }
                                    dirty = true;
                                }
                                WireMsg::LiveDragCancel { transfer_id } => {
                                    if rx_ole_drag
                                        .as_ref()
                                        .is_some_and(|o| o.transfer_id == transfer_id)
                                        && let Some(mut ole) = rx_ole_drag.take()
                                    {
                                        ole.cancel();
                                    }
                                    beam_rx_hub.cancel_transfer(&peer_id, transfer_id);
                                    if rx_live_drag
                                        .as_ref()
                                        .is_some_and(|(g, _, _)| g.transfer_id == transfer_id)
                                    {
                                        rx_live_drag = None;
                                        active_beam = None;
                                    }
                                    dirty = true;
                                }
                                WireMsg::BeamStart {
                                    transfer_id,
                                    from_name,
                                    title,
                                    file_count,
                                    total_bytes,
                                    is_folder,
                                    is_clipboard,
                                    is_live_drag,
                                    is_app_update,
                                } => {
                                    let dest_dir = st
                                        .beam_dest_override
                                        .clone()
                                        .unwrap_or_else(|| {
                                            config::resolve_beam_destination_dir(st.config.beam_dest)
                                        });
                                    if let Ok(prog) = beam_rx_hub.start_receive(
                                        &peer_id,
                                        transfer_id,
                                        from_name,
                                        title,
                                        file_count,
                                        total_bytes,
                                        is_folder,
                                        is_clipboard,
                                        is_live_drag,
                                        is_app_update,
                                        &dest_dir,
                                    ) {
                                        active_beam = Some(prog);
                                        dirty = true;
                                    }
                                }
                                WireMsg::BeamDir {
                                    transfer_id,
                                    rel_path,
                                } => {
                                    beam_rx_hub.make_dir(&peer_id, transfer_id, &rel_path);
                                }
                                WireMsg::BeamChunk {
                                    transfer_id,
                                    rel_path,
                                    data,
                                } => {
                                    if let Some(prog) = beam_rx_hub.write_chunk(
                                        &peer_id,
                                        transfer_id,
                                        &rel_path,
                                        &data,
                                    ) {
                                        if let Some(ref mut ole) = rx_ole_drag
                                            && ole.transfer_id == transfer_id
                                        {
                                            ole.touch();
                                        }
                                        if let Some((ref mut g, _, _)) = rx_live_drag
                                            && g.transfer_id == transfer_id
                                        {
                                            g.done_bytes = prog.done_bytes;
                                        }
                                        active_beam = Some(prog);
                                        dirty = true;
                                    }
                                }
                                WireMsg::BeamComplete { transfer_id } => {
                                    if let Some(ref mut ole) = rx_ole_drag
                                        && ole.transfer_id == transfer_id
                                    {
                                        let _ = beam_rx_hub.finish_receive(&peer_id, transfer_id);
                                        active_beam = None;
                                        if let Some((ref mut g, _, _)) = rx_live_drag
                                            && g.transfer_id == transfer_id
                                        {
                                            g.done_bytes = g.total_bytes;
                                        }
                                        if let Some(pt) = ole.drop_pending_at {
                                            ole.trigger_drop(pt);
                                        }
                                        dirty = true;
                                        continue;
                                    }
                                    if let Some((done, committed, is_cb)) =
                                        beam_rx_hub.finish_receive(&peer_id, transfer_id)
                                    {
                                        active_beam = None;
                                        if done.is_app_update && enable_live_io {
                                            match file_beam::apply_staged_self_update(&done.primary_path) {
                                                Ok(()) => {
                                                    st.log("Installed updated WinGlide binary from peer — reloading now…");
                                                    drop(st);
                                                    shutdown.store(true, Ordering::SeqCst);
                                                    drop(speaker_tx.take()); drop(cam_tx.take());
                                                    capture_ctl.set_redirecting(false);
                                                    driver.release_all_injected();
                                                    config::spawn_self_restart(true);
                                                    std::process::exit(0);
                                                }
                                                Err(e) => {
                                                    st.log(format!("Auto-update failed: {e}"));
                                                }
                                            }
                                            dirty = true;
                                            continue;
                                        }
                                        finalize_received_transfer(
                                            &mut st,
                                            &peer_id,
                                            done,
                                            committed,
                                            is_cb,
                                            enable_live_io,
                                            &mut recent_transfers,
                                            None,
                                        );
                                        if let Some((ref mut g, ref mut clear_at, _)) = rx_live_drag
                                            && g.transfer_id == transfer_id
                                        {
                                            g.done_bytes = g.total_bytes;
                                            g.dropped_flash = true;
                                            *clear_at =
                                                Some(Instant::now() + Duration::from_millis(280));
                                        }
                                        dirty = true;
                                    } else if let Some((ref mut g, _, _)) = rx_live_drag
                                        && g.transfer_id == transfer_id
                                    {
                                        // Staged & ready while user is still moving live drag ghost!
                                        g.done_bytes = g.total_bytes;
                                        active_beam = None;
                                        dirty = true;
                                    }
                                }
                                WireMsg::BeamCancel { .. } => {
                                    if rx_ole_drag
                                        .as_ref()
                                        .is_some_and(|o| o.peer_id == peer_id)
                                        && let Some(mut ole) = rx_ole_drag.take()
                                    {
                                        ole.cancel();
                                    }
                                    active_beam = None;
                                    rx_live_drag = None;
                                    beam_rx_hub.cancel_peer(&peer_id);
                                    dirty = true;
                                }
                                other_msg => {
                                    let was_driven = st.driven_by.clone();
                                    let prev_ghost_lbl = rx_live_drag
                                        .as_ref()
                                        .map(|(g, _, _)| g.target_label.clone());
                                    handle_inbound_peer_msg(
                                        &mut st,
                                        &peer_id,
                                        other_msg,
                                        &driver,
                                        &cached_monitors,
                                        local_dpi_cache.0,
                                        &mut driven_edge,
                                        &mut highest_in_seq,
                                        &mut last_ack_sent,
                                        &clipboard_worker,
                                        &ev_tx,
                                        &mut mic_rx,
                                        &mut mic_rx_last_attempt,
                                        &mut speaker_rx,
                                        &mut speaker_rx_last_attempt,
                                        &mut rx_live_drag,
                                        enable_live_io,
                                    );
                                    let cur_ghost_lbl = rx_live_drag
                                        .as_ref()
                                        .map(|(g, _, _)| g.target_label.clone());
                                    if was_driven.is_some()
                                        && st.driven_by.is_none()
                                        && rx_ole_drag
                                            .as_ref()
                                            .is_some_and(|o| o.drop_requested_at.is_none())
                                        && let Some(mut ole) = rx_ole_drag.take()
                                    {
                                        ole.cancel();
                                    }
                                    if st.driven_by != was_driven || cur_ghost_lbl != prev_ghost_lbl
                                    {
                                        dirty = true;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        // 3. Drain Local Hardware Input Events (Unlimited Drain + High-DPI RawDelta Burst Coalescing)
        loop {
            let Some(cev) = pending_cev.take().or_else(|| capture_rx.try_recv().ok()) else {
                break;
            };
            match cev {
                CapturedEvent::RawDelta { mut dx, mut dy } => {
                    // Coalesce up to 8 queued micro-deltas so 1000Hz–8000Hz mice never lag!
                    let mut merged = 1usize;
                    while merged < 8 {
                        match capture_rx.try_recv() {
                            Ok(CapturedEvent::RawDelta { dx: dx2, dy: dy2 }) => {
                                dx += dx2;
                                dy += dy2;
                                merged += 1;
                            }
                            Ok(other) => {
                                pending_cev = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }

                    let mut st = shared.lock().unwrap();
                    if let Some(peer_id) = st.driving_peer.clone() {
                        let spd = st.config.pointer_speed;
                        let sx = dx as f32 * spd + st.frac_x;
                        let sy = dy as f32 * spd + st.frac_y;
                        let ix = sx.trunc() as i32;
                        let iy = sy.trunc() as i32;
                        st.frac_x = sx - ix as f32;
                        st.frac_y = sy - iy as f32;
                        if ix != 0 || iy != 0 {
                            st.seq_counter += 1;
                            let seq = st.seq_counter;
                            let mv = WireMsg::MouseMove {
                                seq,
                                dx: ix,
                                dy: iy,
                            };
                            let sent_udp = if st.config.auto_direct_link
                                && let Some(ref sock) = fast_udp
                                && let Some(sess) = udp_sessions.get_mut(&peer_id)
                                && let Some((fast_addr, _, _)) = sess.live_fast_target()
                                && encode_fast_wire(
                                    &mv,
                                    &mut fast_wire_scratch,
                                    &mut fast_inner_scratch,
                                )
                                && sess.seal_datagram(&fast_inner_scratch, &mut fast_pkt_scratch)
                            {
                                sock.send_to(&fast_pkt_scratch, fast_addr).is_ok()
                            } else {
                                false
                            };
                            if !sent_udp
                                && let Some(link) = st.out_links.get(&peer_id)
                            {
                                let _ = link.tx.send(mv);
                            }
                        }
                    } else if let Some((owner_id, route)) = st.driven_by.clone() {
                        // Apple Universal Control-style handoff: if the remote mouse has been idle
                        // for > 1.2 s and the user moves THIS laptop's own physical mouse, reclaim
                        // local control immediately so neither laptop ever feels stuck!
                        if st.driven_last_input_at.elapsed() >= Duration::from_millis(1200)
                            && dx.abs() + dy.abs() >= 24
                        {
                            end_driven(&mut st, &driver, true);
                            local_edge.arm_arrival_grace(Instant::now());
                            dirty = true;
                        } else {
                            check_driven_edge_crossing(
                                &mut st,
                                &owner_id,
                                route,
                                dx,
                                dy,
                                &driver,
                                &cached_monitors,
                                &mut driven_edge,
                                &ev_tx,
                                enable_live_io,
                            );
                        }
                    } else if !st.config.paused {
                        if zones_dirty {
                            let zones: Vec<EdgeZoneConfig> = st
                                .config
                                .peers
                                .iter()
                                .filter_map(|p| {
                                    let side = p.side?;
                                    if p.send_enabled
                                        && st.out_links.get(&p.id).is_some_and(|l| l.accepts)
                                    {
                                        Some(EdgeZoneConfig {
                                            peer_id: p.id.clone(),
                                            side,
                                            source_monitor: p.source_monitor,
                                        })
                                    } else {
                                        None
                                    }
                                })
                                .collect();
                            local_edge.set_zones(&zones, st.config.resistance_px);
                            zones_dirty = false;
                        }

                        let pos = driver.cursor_pos();
                        if let Some((ghost, clear_at, _)) = rx_live_drag.as_mut()
                            && clear_at.is_none()
                        {
                            ghost.cursor_pos = pos;
                            if enable_live_io {
                                move_live_drag_ghost(
                                    pos.0 + LIVE_GHOST_OFFSET_X,
                                    pos.1 + LIVE_GHOST_OFFSET_Y,
                                );
                            }
                        }

                        let held_mask = capture_ctl.held_buttons_mask.load(Ordering::Relaxed);
                        // Synchronous fallback probe if the user flicks to the screen edge faster than 32 ms!
                        if enable_live_io
                            && st.config.edge_folder_drag
                            && (held_mask & 1) != 0
                            && local_drag_paths.is_empty()
                            && !local_press_probed_sync
                            && let Some((px, py)) = local_press_pos
                            && (pos.0 - px).abs() + (pos.1 - py).abs() >= 12
                        {
                            local_press_probed_sync = true;
                            local_drag_paths = file_beam::query_dragged_explorer_paths_at(px, py);
                        }
                        let has_file_drag = st.config.edge_folder_drag
                            && (held_mask & 1) != 0
                            && !local_drag_paths.is_empty();
                        let dragging_blocked =
                            st.config.block_while_dragging && held_mask != 0 && !has_file_drag;

                        // Seamless Screen-Edge Folder/File Drop Portal fallback (for external non-Explorer drags):
                        if enable_live_io
                            && st.config.edge_folder_drag
                            && (held_mask & 1) != 0
                            && !has_file_drag
                        {
                            let next_portal = find_edge_drop_portal(&st, &cached_monitors, pos);
                            let changed_p = edge_drop_portal
                                .as_ref()
                                .map(|p| (&p.peer_id, p.side))
                                != next_portal.as_ref().map(|p| (&p.peer_id, p.side));
                            if changed_p {
                                edge_drop_portal = next_portal;
                                dirty = true;
                            }
                        } else if edge_drop_portal.is_some() {
                            edge_drop_portal = None;
                            dirty = true;
                        }

                        // Query foreground fullscreen window ONLY when cursor is near a monitor edge (cached 350 ms)
                        let near_any_edge = cached_monitors.iter().any(|m| {
                            (pos.0 - m.x).abs() <= 4
                                || (pos.0 - m.right()).abs() <= 4
                                || (pos.1 - m.y).abs() <= 4
                                || (pos.1 - m.bottom()).abs() <= 4
                        });
                        let fullscreen_blocked = if st.config.hold_fullscreen && near_any_edge {
                            if fullscreen_cache.1.elapsed() >= Duration::from_millis(350) {
                                fullscreen_cache = (
                                    driver.is_fullscreen_active(&cached_monitors),
                                    Instant::now(),
                                );
                            }
                            fullscreen_cache.0
                        } else {
                            false
                        };

                        match local_edge.feed(
                            &cached_monitors,
                            pos,
                            dx,
                            dy,
                            dragging_blocked || fullscreen_blocked,
                            Instant::now(),
                        ) {
                            EdgeOutcome::Pass { max_pressure } => {
                                if max_pressure <= 0.01
                                    && st.glow.as_ref().is_some_and(|g| {
                                        !g.3 && g.4.elapsed() > Duration::from_millis(90)
                                    })
                                {
                                    st.glow = None;
                                    dirty = true;
                                }
                            }
                            EdgeOutcome::Hold {
                                side,
                                pressure,
                                clamped_pos,
                                ..
                            } => {
                                driver.set_cursor_pos(clamped_pos.0, clamped_pos.1);
                                if st.config.edge_glow && pressure > 0.02 {
                                    let mon =
                                        active_edge_monitor(&cached_monitors, clamped_pos, side);
                                    st.glow = Some((side, mon, pressure, false, Instant::now()));
                                    dirty = true;
                                }
                            }
                            EdgeOutcome::Cross {
                                peer_id,
                                departure_side,
                                arrival_side,
                                offset,
                            } => {
                                if st.config.edge_glow {
                                    let mon =
                                        active_edge_monitor(&cached_monitors, pos, departure_side);
                                    st.glow = Some((departure_side, mon, 1.0, true, Instant::now()));
                                }
                                let dragged = if has_file_drag {
                                    edge_drop_portal = None;
                                    local_press_pos = None;
                                    if enable_live_io {
                                        // Cleanly abort local Windows Explorer's OLE DoDragDrop loop
                                        // before redirecting cursor onto the connected laptop!
                                        driver.inject_key(0x1B, 0x01, false, true);
                                        driver.inject_key(0x1B, 0x01, false, false);
                                        driver.inject_mouse_button(MouseBtn::Left, false);
                                    }
                                    Some(std::mem::take(&mut local_drag_paths))
                                } else {
                                    None
                                };
                                start_driving_peer(
                                    &mut st,
                                    &peer_id,
                                    Some(arrival_side),
                                    offset,
                                    local_dpi_cache.0,
                                    &capture_ctl,
                                    &clipboard_worker,
                                    &ev_tx,
                                    enable_live_io,
                                );
                                if let Some(paths) = dragged
                                    && let Some(link) = st.out_links.get(&peer_id)
                                {
                                    let out_tx = link.tx.clone();
                                    let caps = link.peer_caps;
                                    let pname = st
                                        .config
                                        .peers
                                        .iter()
                                        .find(|p| p.id == peer_id)
                                        .map(|p| p.display_name().to_string())
                                        .unwrap_or_else(|| "Remote Laptop".into());
                                    let my_name = st.config.machine_name.clone();
                                    let tid = beam_id_counter;
                                    beam_id_counter = beam_id_counter.wrapping_add(1);
                                    let peer_v050 = (caps & PROTO_CAPS_V050) != 0;
                                    let cflag = Arc::new(AtomicBool::new(false));
                                    st.log(format!(
                                        "Live cross-screen drag -> {pname} ({} item{})",
                                        paths.len(),
                                        if paths.len() == 1 { "" } else { "s" }
                                    ));
                                    spawn_beam_sender(
                                        tid,
                                        pname,
                                        my_name,
                                        paths.clone(),
                                        false,
                                        peer_v050,
                                        false,
                                        Arc::clone(&cflag),
                                        out_tx,
                                        ev_tx.clone(),
                                    );
                                    if peer_v050 {
                                        tx_live_drag = Some((peer_id, tid, cflag, paths));
                                    }
                                }
                                dirty = true;
                            }
                        }
                    }
                }
                other_cev => {
                    let mut st = shared.lock().unwrap();
                    match other_cev {
                        CapturedEvent::PanicHome => {
                            cancel_tx_live_drag(&st, &mut tx_live_drag);
                            if let Some(mut ole) = rx_ole_drag.take() {
                                ole.cancel();
                            }
                            rx_live_drag = None;
                            local_drag_paths.clear();
                            end_driving(&mut st, &capture_ctl);
                            end_driven(&mut st, &driver, true);
                            local_edge.arm_arrival_grace(Instant::now());
                            st.log("Emergency shortcut pressed — input returned home");
                            dirty = true;
                        }
                        CapturedEvent::TriggerToggle => {
                            dirty = true;
                            if let Some(mut ole) = rx_ole_drag.take() {
                                ole.cancel();
                            }
                            if st.driving_peer.is_some() {
                                cancel_tx_live_drag(&st, &mut tx_live_drag);
                                end_driving(&mut st, &capture_ctl);
                                local_edge.arm_arrival_grace(Instant::now());
                            } else if st.driven_by.is_some() {
                                end_driven(&mut st, &driver, true);
                            } else if let Some(target) = pick_shortcut_peer(&st) {
                                start_driving_peer(
                                    &mut st,
                                    &target,
                                    None,
                                    0.5,
                                    local_dpi_cache.0,
                                    &capture_ctl,
                                    &clipboard_worker,
                                    &ev_tx,
                                    enable_live_io,
                                );
                            }
                        }
                        CapturedEvent::TriggerHold(down) => {
                            dirty = true;
                            if down {
                                if st.driving_peer.is_none()
                                    && st.driven_by.is_none()
                                    && let Some(target) = pick_shortcut_peer(&st)
                                {
                                    start_driving_peer(
                                        &mut st,
                                        &target,
                                        None,
                                        0.5,
                                        local_dpi_cache.0,
                                        &capture_ctl,
                                        &clipboard_worker,
                                        &ev_tx,
                                        enable_live_io,
                                    );
                                }
                            } else if st.driving_peer.is_some() {
                                cancel_tx_live_drag(&st, &mut tx_live_drag);
                                end_driving(&mut st, &capture_ctl);
                                local_edge.arm_arrival_grace(Instant::now());
                            }
                        }
                        CapturedEvent::Key {
                            vk,
                            scan,
                            extended,
                            down,
                        } => {
                            if down && vk == 0x1B && (tx_live_drag.is_some() || rx_ole_drag.is_some()) {
                                cancel_tx_live_drag(&st, &mut tx_live_drag);
                                if let Some(mut ole) = rx_ole_drag.take() {
                                    ole.cancel();
                                }
                                rx_live_drag = None;
                                st.log("Cancelled cross-screen live drag (Escape)");
                            } else if let Some(peer_id) = st.driving_peer.clone() {
                                st.seq_counter += 1;
                                let seq = st.seq_counter;
                                if let Some(link) = st.out_links.get(&peer_id) {
                                    let _ = link.tx.send(WireMsg::Key {
                                        seq,
                                        vk,
                                        scan,
                                        extended,
                                        down,
                                    });
                                }
                            }
                        }
                        CapturedEvent::SpeakerVolumeKey {
                            vk,
                            scan,
                            extended,
                            down,
                        } => {
                            // A volume key pressed here while this PC's sound plays on a peer's
                            // speaker: the peer playing it applies it (others ignore it).
                            let msg = WireMsg::SpeakerVolumeKey {
                                vk,
                                scan,
                                extended,
                                down,
                            };
                            for (pid, l) in &st.out_links {
                                if (l.peer_caps & PROTO_CAPS_V0107_SPEAKER_KEYS) != 0 {
                                    let _ = l.tx.send(msg.clone());
                                } else if let Some(in_l) = st.in_links.get(pid)
                                    && (in_l.peer_caps & PROTO_CAPS_V0107_SPEAKER_KEYS) != 0
                                {
                                    let _ = in_l.tx.send(msg.clone());
                                }
                            }
                            for (pid, l) in &st.in_links {
                                if !st.out_links.contains_key(pid)
                                    && (l.peer_caps & PROTO_CAPS_V0107_SPEAKER_KEYS) != 0
                                {
                                    let _ = l.tx.send(msg.clone());
                                }
                            }
                        }
                        CapturedEvent::LocalLeftButton { down, x, y } => {
                            if down {
                                local_drag_paths.clear();
                                local_press_pos = Some((x, y));
                                local_press_probed_sync = false;
                                if enable_live_io
                                    && st.driving_peer.is_none()
                                    && st.driven_by.is_none()
                                    && !st.config.paused
                                    && st.config.edge_folder_drag
                                    && !st.out_links.is_empty()
                                {
                                    let tx_cand = ev_tx.clone();
                                    thread::spawn(move || {
                                        // Give Windows Explorer 32 ms to select the clicked icon before querying SVGIO_SELECTION!
                                        thread::sleep(Duration::from_millis(32));
                                        let paths = file_beam::query_dragged_explorer_paths_at(x, y);
                                        if !paths.is_empty() {
                                            let _ = tx_cand
                                                .send(InternalEvent::LocalDragCandidate(paths));
                                        }
                                    });
                                }
                            } else {
                                local_press_pos = None;
                                local_drag_paths.clear();
                                if edge_drop_portal.is_some() {
                                    edge_drop_portal = None;
                                    dirty = true;
                                }
                                // If user dragged a folder FROM a remote laptop BACK onto this laptop and released:
                                if let Some(ref mut ole) = rx_ole_drag {
                                    let pid = ole.peer_id.clone();
                                    let tid = ole.transfer_id;
                                    ole.touch();
                                    ole.drop_requested_at = Some((x, y));
                                    if beam_rx_hub.is_stream_ready(&pid, tid) {
                                        ole.trigger_drop((x, y));
                                    } else {
                                        ole.drop_pending_at = Some((x, y));
                                        ole.drop_pending_since = Some(Instant::now());
                                    }
                                    dirty = true;
                                }
                            }
                        }
                        CapturedEvent::MouseButton { button, down } => {
                            if !down && edge_drop_portal.is_some() {
                                edge_drop_portal = None;
                                dirty = true;
                            }
                            if button == MouseBtn::Left {
                                if down {
                                    local_drag_paths.clear();
                                    if enable_live_io
                                        && st.driving_peer.is_none()
                                        && st.driven_by.is_none()
                                        && !st.config.paused
                                        && st.config.edge_folder_drag
                                        && !st.out_links.is_empty()
                                    {
                                        let down_pos = driver.cursor_pos();
                                        let tx_cand = ev_tx.clone();
                                        thread::spawn(move || {
                                            // Wait briefly so Explorer updates SVGIO_SELECTION on newly clicked icons!
                                            thread::sleep(Duration::from_millis(32));
                                            let paths = file_beam::query_dragged_explorer_paths_at(
                                                down_pos.0, down_pos.1,
                                            );
                                            if !paths.is_empty() {
                                                let _ = tx_cand
                                                    .send(InternalEvent::LocalDragCandidate(paths));
                                            }
                                        });
                                    }
                                } else {
                                    local_drag_paths.clear();
                                    if let Some((drag_pid, tid, _, _)) = tx_live_drag.take() {
                                        if let Some(link) = st.out_links.get(&drag_pid) {
                                            let _ =
                                                link.tx.send(WireMsg::LiveDragDrop { transfer_id: tid });
                                        }
                                        dirty = true;
                                        continue;
                                    }
                                }
                            }
                            if let Some(peer_id) = st.driving_peer.clone() {
                                st.seq_counter += 1;
                                let seq = st.seq_counter;
                                if let Some(link) = st.out_links.get(&peer_id) {
                                    let _ = link.tx.send(WireMsg::MouseButton { seq, button, down });
                                }
                            }
                        }
                        CapturedEvent::MouseWheel { horizontal, delta } => {
                            if let Some(peer_id) = st.driving_peer.clone() {
                                st.seq_counter += 1;
                                let seq = st.seq_counter;
                                let mut scaled =
                                    (delta as f32 * st.config.scroll_speed).round() as i32;
                                if st.config.natural_scroll {
                                    scaled = -scaled;
                                }
                                if scaled != 0
                                    && let Some(link) = st.out_links.get(&peer_id)
                                {
                                    let _ = link.tx.send(WireMsg::MouseWheel {
                                        seq,
                                        horizontal,
                                        delta: scaled,
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        // 4. Manage Live Microphone Capture & Playout Streams + RawInput Idle Gate
        let (want_mic_tx, desired_mic_src, auto_def_mic, has_active_peers, has_countdown) = {
            let st = shared.lock().unwrap();
            let active_peers = !st.out_links.is_empty() || st.driven_by.is_some();
            capture_ctl
                .has_active_peers
                .store(active_peers, Ordering::Relaxed);
            let want_tx = enable_live_io
                && !st.config.paused
                && match st.config.mic_share_mode {
                    MicShareMode::Off => false,
                    MicShareMode::FollowCursor => st.driving_peer.is_some(),
                    MicShareMode::AlwaysStream => !st.out_links.is_empty(),
                };
            (
                want_tx,
                st.config.mic_input_source.clone(),
                st.config.auto_default_remote_mic,
                active_peers,
                st.pair_host.is_some(),
            )
        };

        let mic_default_changed = mic_tx.as_ref().is_some_and(|m| {
            audio_bridge::default_endpoint_changed(
                &desired_mic_src,
                m.opened_default_id.as_deref(),
                audio_inventory.default_mic_id.as_deref(),
                &m.device_name,
                &audio_inventory.default_mic_name,
                true,
            )
        });
        // A link moving drops the outgoing link for about a second: keep the mic open through it.
        let want_mic_tx = mic_stop_grace.keep_running(want_mic_tx, monotonic_ms());
        if mic_tx.as_ref().is_some_and(|m| m.failed()) {
            // Mic unplugged or Windows Audio restarted: reopen it rather than send silence.
            mic_tx = None;
            shared
                .lock()
                .unwrap()
                .log("Microphone stream stopped; reopening it");
            dirty = true;
        }
        let mic_source_switched = active_mic_source != desired_mic_src;
        if want_mic_tx
            && (mic_tx.is_none() || mic_source_switched || mic_default_changed)
            && (mic_source_switched || Instant::now() >= mic_tx_retry_at)
        {
            mic_tx = None;
            let tx_mic = ev_tx.clone();
            match MicCaptureStream::start(&desired_mic_src, move |samples| {
                let _ = tx_mic.send(InternalEvent::LocalMicFrame(samples));
            }) {
                Ok(stream) => {
                    shared.lock().unwrap().log(format!(
                        "Sharing microphone ({}) at 24 kHz low-latency",
                        stream.device_name
                    ));
                    active_mic_source = desired_mic_src;
                    mic_tx = Some(stream);
                    mic_tx_error.clear();
                    if mic_default_changed {
                        mic_tx_retry_at = Instant::now() + Duration::from_secs(3);
                    }
                    dirty = true;
                }
                Err(e) => {
                    // Try again in 5 s; the share setting stays as the user left it.
                    mic_tx_retry_at = Instant::now() + Duration::from_secs(5);
                    if mic_tx_error != e {
                        shared
                            .lock()
                            .unwrap()
                            .log(format!("Microphone share unavailable (retrying): {e}"));
                        mic_tx_error = e;
                        dirty = true;
                    }
                }
            }
        } else if !want_mic_tx && mic_tx.is_some() {
            mic_tx = None;
            dirty = true;
        }

        if mic_rx.as_ref().is_some_and(|(playout, _, last_at)| {
            playout.failed() || last_at.elapsed() >= Duration::from_millis(3500)
        }) {
            // Stream ended, or its output died: the next frame opens a fresh one.
            mic_rx = None;
            dirty = true;
        }
        if speaker_tx.as_ref().is_some_and(|stream| stream.failed()) {
            speaker_tx = None;
            speaker_tx_last_try = Instant::now() - Duration::from_secs(10);
            shared
                .lock()
                .unwrap()
                .log("Shared speaker capture interrupted — reopening…");
            dirty = true;
        }
        if speaker_rx.as_ref().is_some_and(|(playout, _, _)| playout.failed()) {
            drop_speaker_rx_async(&mut speaker_rx);
            dirty = true;
        }

        // Windows' default mic follows the peer's mic into the WinGlide mic and back.
        if enable_live_io {
            let action = mic_policy.tick(
                auto_def_mic,
                mic_rx.is_some(),
                audio_inventory.virtual_mic_capture_id.as_deref(),
                &audio_inventory.default_mic_roles,
                monotonic_ms(),
            );
            apply_mic_action(action, &ev_tx);
            persist_saved_mics(&shared, &mic_policy);
        }

        // Expire dropped flash card on receiver after 280 ms
        if rx_live_drag
            .as_ref()
            .and_then(|(_, clear_at, _)| *clear_at)
            .is_some_and(|t| Instant::now() >= t)
        {
            rx_live_drag = None;
            dirty = true;
        }

        // Watchdog for native Windows Shell `SHDoDragDrop`: guarantees no white drag thumbnail
        // or `+ Copy` badge can ever freeze on screen during huge multi-second transfers or stalls!
        if let Some(ref ole) = rx_ole_drag {
            if ole.is_finished() {
                rx_ole_drag = None;
                dirty = true;
            } else if ole
                .drop_pending_since
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(800))
            {
                // User already released the mouse button on a large file (e.g. 90 MB .mp4) that is
                // still streaming: immediately dismiss the Windows Shell drag thumbnail and commit
                // cleanly into the exact hovered folder / Desktop as soon as BeamComplete arrives!
                if let Some(mut old_ole) = rx_ole_drag.take() {
                    let drop_pt = old_ole.drop_pending_at.unwrap_or_else(|| driver.cursor_pos());
                    let pid = old_ole.peer_id.clone();
                    let tid = old_ole.transfer_id;
                    old_ole.cancel();
                    let (target_dir, target_label) = {
                        let st = shared.lock().unwrap();
                        let fb = st
                            .beam_dest_override
                            .clone()
                            .unwrap_or_else(|| config::resolve_beam_destination_dir(st.config.beam_dest));
                        if enable_live_io {
                            file_beam::resolve_drop_target_at(
                                drop_pt.0,
                                drop_pt.1,
                                &fb,
                                st.config.beam_dest.label(),
                            )
                        } else {
                            (fb, st.config.beam_dest.label().to_string())
                        }
                    };
                    if let Some((done, committed, is_cb)) =
                        beam_rx_hub.commit_live_drag_drop(&pid, tid, target_dir)
                    {
                        let mut st = shared.lock().unwrap();
                        active_beam = None;
                        finalize_received_transfer(
                            &mut st,
                            &pid,
                            done,
                            committed,
                            is_cb,
                            enable_live_io,
                            &mut recent_transfers,
                            Some(&target_label),
                        );
                        if let Some((ref mut g, ref mut clear_at, _)) = rx_live_drag
                            && g.transfer_id == tid
                        {
                            g.done_bytes = g.total_bytes;
                            g.dropped_flash = true;
                            g.target_label = format!("Dropped into {target_label}");
                            *clear_at = Some(Instant::now() + Duration::from_millis(280));
                        }
                    } else if let Some((ref mut g, _, _)) = rx_live_drag
                        && g.transfer_id == tid
                    {
                        g.target_label = format!("Saving to {target_label}…");
                    }
                    dirty = true;
                }
            } else if ole.drop_requested_at.is_none()
                && (ole.last_activity_at.elapsed() >= Duration::from_secs(12)
                    || ole.started_at.elapsed() >= Duration::from_secs(90))
            {
                if let Some(mut old_ole) = rx_ole_drag.take() {
                    let pid = old_ole.peer_id.clone();
                    let tid = old_ole.transfer_id;
                    old_ole.cancel();
                    beam_rx_hub.cancel_transfer(&pid, tid);
                    if rx_live_drag
                        .as_ref()
                        .is_some_and(|(g, _, _)| g.transfer_id == tid)
                    {
                        rx_live_drag = None;
                        active_beam = None;
                    }
                    shared
                        .lock()
                        .unwrap()
                        .log("Cleared idle Windows Shell drag overlay cleanly");
                    dirty = true;
                }
            }
        }

        // Native Windows 11 On-Demand Shared Webcam Lifecycle (Receiver Virtual Camera + Sender Capture)
        if enable_live_io {
            let (cam_mode, cam_src, rx_peer_opt, paused_now) = {
                let st = shared.lock().unwrap();
                let rx_peer = st.config.cam_receive_from_peer.as_ref().and_then(|pid| {
                    let pname = st
                        .config
                        .peers
                        .iter()
                        .find(|p| &p.id == pid)
                        .map(|p| p.display_name().to_string())?;
                    let tx = st
                        .out_links
                        .get(pid)
                        .map(|l| l.tx.clone())
                        .or_else(|| st.in_links.get(pid).map(|l| l.tx.clone()));
                    Some((pid.clone(), pname, tx))
                });
                (
                    st.config.cam_share_mode,
                    st.config.cam_input_source.clone(),
                    rx_peer,
                    st.config.paused,
                )
            };

            // 1. Receiver Virtual Camera (`MFCreateVirtualCamera` -> "WinGlide Camera (<Peer>)")
            if let Some((ref rx_pid, ref rx_name, ref rx_tx)) = rx_peer_opt {
                let need_start = cam_vcam
                    .lock()
                    .map(|g| g.as_ref().is_none_or(|(p, _)| p != rx_pid))
                    .unwrap_or(false);
                if need_start
                    && !cam_vcam_starting
                    && cam_vcam_last_try.elapsed() >= Duration::from_secs(4)
                {
                    cam_vcam_last_try = Instant::now();
                    cam_vcam_starting = true;
                    if let Some(old) = cam_vcam.lock().ok().and_then(|mut g| g.take()) {
                        thread::spawn(move || drop(old));
                    }
                    // MFCreateVirtualCamera can take seconds: start it on a worker thread.
                    let (pid, name, tx_done) = (rx_pid.clone(), rx_name.clone(), ev_tx.clone());
                    thread::spawn(move || {
                        let result = VirtualCameraSession::start(&name);
                        let _ = tx_done.send(InternalEvent::VirtualCameraStarted {
                            peer_id: pid,
                            result,
                        });
                    });
                }
                // Poll FrameServer demand every 250 ms and notify sender to wake/sleep its webcam LED!
                if cam_last_demand_poll.elapsed() >= Duration::from_millis(250) {
                    cam_last_demand_poll = Instant::now();
                    let now_demand = cam_vcam
                        .lock()
                        .ok()
                        .and_then(|g| g.as_ref().map(|(_, s)| s.is_in_demand()))
                        .unwrap_or(false)
                        && !paused_now;
                    let flipped = now_demand != cam_rx_in_demand;
                    if flipped
                        || (now_demand && cam_last_demand_sent.elapsed() >= Duration::from_millis(1400))
                    {
                        cam_rx_in_demand = now_demand;
                        cam_last_demand_sent = Instant::now();
                        if let Some(tx) = rx_tx {
                            let _ = tx.send(WireMsg::CameraDemand {
                                active: now_demand,
                                width: cam_bridge::CAM_WIDTH as u16,
                                height: cam_bridge::CAM_HEIGHT as u16,
                                fps: cam_bridge::CAM_FPS,
                            });
                        }
                        if flipped {
                            dirty = true;
                        }
                    }
                }
            } else {
                let old = cam_vcam.lock().ok().and_then(|mut g| g.take());
                let had_vcam = old.is_some();
                if let Some(old) = old {
                    thread::spawn(move || drop(old));
                }
                if had_vcam || cam_rx_in_demand {
                    cam_rx_in_demand = false;
                    cam_error.clear();
                    dirty = true;
                }
            }

            // 2. Sender Physical Webcam Capture (ONLY opens camera & turns LED ON while demanded!)
            if cam_remote_demand
                .as_ref()
                .is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(4))
            {
                cam_remote_demand = None;
                dirty = true;
            }
            let demand_peer_connected = cam_remote_demand.as_ref().is_some_and(|(pid, _)| {
                let st = shared.lock().unwrap();
                st.out_links.contains_key(pid) || st.in_links.contains_key(pid)
            });
            let want_cam_tx = !paused_now
                && cam_mode == CamShareMode::OnDemand
                && demand_peer_connected;
            cam_tx_wanted = want_cam_tx;

            if cam_tx.as_ref().is_some_and(|c| c.failed()) {
                // Unplugged or stuck: close it and open it again below (after the 2 s backoff).
                if let Some(old) = cam_tx.take() {
                    thread::spawn(move || drop(old));
                }
                shared
                    .lock()
                    .unwrap()
                    .log("Webcam stopped responding; restarting it");
                dirty = true;
            }
            if want_cam_tx {
                let need_restart = cam_tx.is_none() || active_cam_source != cam_src;
                if need_restart
                    && !cam_tx_starting
                    && cam_tx_last_try.elapsed() >= Duration::from_secs(2)
                {
                    cam_tx_last_try = Instant::now();
                    cam_tx_starting = true;
                    if let Some(old) = cam_tx.take() {
                        thread::spawn(move || drop(old));
                    }
                    // Opening a webcam waits up to 4 s: do it on a worker thread.
                    let latest_slot = Arc::clone(&cam_latest_tx);
                    let tx_ev = ev_tx.clone();
                    let tx_done = ev_tx.clone();
                    let src = cam_src.clone();
                    thread::spawn(move || {
                        let result = CamCaptureStream::start(&src, move |seq, w, h, jpeg| {
                            if let Ok(mut g) = latest_slot.lock() {
                                *g = Some((seq, w, h, jpeg));
                            }
                            let _ = tx_ev.send(InternalEvent::CameraTxFrameReady);
                        });
                        let _ = tx_done.send(InternalEvent::CameraTxStarted { source: src, result });
                    });
                }
            } else if let Some(old) = cam_tx.take() {
                thread::spawn(move || drop(old));
                shared
                    .lock()
                    .unwrap()
                    .log("Stopped webcam capture (camera LED off)");
                dirty = true;
            }

            // 3. Shared Speaker Lifecycle (48 kHz Stereo WASAPI Process Loopback <-> Attached Speaker)
            let (spk_mode, spk_mute_local, spk_rx_peer, spk_target, spk_gain, spk_paused, has_spk_peer, has_spk_key_peer) = {
                let st = shared.lock().unwrap();
                let has_peer = st
                    .out_links
                    .values()
                    .any(|l| (l.peer_caps & PROTO_CAPS_V010_SPEAKER) != 0)
                    || st
                        .in_links
                        .values()
                        .any(|l| (l.peer_caps & PROTO_CAPS_V010_SPEAKER) != 0);
                let has_key_peer = st
                    .out_links
                    .values()
                    .any(|l| (l.peer_caps & PROTO_CAPS_V0107_SPEAKER_KEYS) != 0)
                    || st
                        .in_links
                        .values()
                        .any(|l| (l.peer_caps & PROTO_CAPS_V0107_SPEAKER_KEYS) != 0);
                let rx_peer = if st.config.allow_remote_speaker
                    && st.config.speaker_share_mode == SpeakerShareMode::Off
                    && !st.config.paused
                {
                    st.config.speaker_receive_from_peer.clone().filter(|pid| {
                        st.out_links.contains_key(pid) || st.in_links.contains_key(pid)
                    })
                } else {
                    None
                };
                (
                    st.config.speaker_share_mode,
                    st.config.speaker_mute_local,
                    rx_peer,
                    st.config.speaker_output_target.clone(),
                    st.config.speaker_rx_gain_pct,
                    st.config.paused,
                    has_peer,
                    has_key_peer,
                )
            };

            // 3a. Sender Loopback Capture (streams this laptop's system audio -> peer's attached speaker)
            let now_spk = Instant::now();
            if has_spk_peer || spk_paused || spk_mode != SpeakerShareMode::StreamToPeer {
                speaker_tx_peer_lost_at = None;
            } else if speaker_tx.is_some() && speaker_tx_peer_lost_at.is_none() {
                speaker_tx_peer_lost_at = Some(now_spk);
            }
            let keep_spk_tx = should_keep_speaker_tx(
                spk_mode,
                spk_paused,
                has_spk_peer,
                speaker_tx_peer_lost_at,
                now_spk,
            );
            let want_spk_tx =
                !spk_paused && spk_mode == SpeakerShareMode::StreamToPeer && has_spk_peer;
            if want_spk_tx {
                if let Some(ref stream) = speaker_tx {
                    stream.set_mute_local(spk_mute_local);
                } else if speaker_tx_last_try.elapsed() >= Duration::from_secs(2) {
                    speaker_tx_last_try = Instant::now();
                    let tx_ev = ev_tx.clone();
                    match SpeakerLoopbackStream::start(
                        spk_mute_local,
                        move |sample_rate, channels, seq, samples| {
                            let _ = tx_ev.send(InternalEvent::LocalSpeakerFrame {
                                sample_rate,
                                channels,
                                seq,
                                samples,
                            });
                        },
                    ) {
                        Ok(stream) => {
                            let mode_lbl = stream.capture_mode.clone();
                            speaker_tx = Some(stream);
                            speaker_error.clear();
                            shared.lock().unwrap().log(format!(
                                "Shared speaker TX active ({mode_lbl})"
                            ));
                            dirty = true;
                        }
                        Err(e) => {
                            if speaker_error != e {
                                speaker_error = e.clone();
                                shared
                                    .lock()
                                    .unwrap()
                                    .log(format!("Shared speaker capture failed: {e}"));
                                dirty = true;
                            }
                        }
                    }
                }
            } else if !keep_spk_tx && speaker_tx.is_some() {
                speaker_tx = None;
                speaker_tx_peer_lost_at = None;
                shared
                    .lock()
                    .unwrap()
                    .log("Stopped speaker streaming (local speaker mute restored)");
                dirty = true;
            }

            // 3b. Receiver Playout (plays peer's 48 kHz stereo audio on this laptop's attached speaker)
            speaker_rx_wanted = spk_rx_peer.is_some();
            if speaker_rx_wanted {
                let mut need_close_for_target = false;
                let mut need_close_for_default = false;
                if let Some((ref playout, ref cur_target, _)) = speaker_rx {
                    playout.set_gain_pct(spk_gain);
                    need_close_for_target = cur_target != &spk_target;
                    need_close_for_default = !need_close_for_target
                        && audio_bridge::default_endpoint_changed(
                            &spk_target,
                            playout.opened_default_id.as_deref(),
                            audio_inventory.default_speaker_id.as_deref(),
                            &playout.sink_name,
                            &audio_inventory.default_speaker_name,
                            true,
                        );
                }
                if need_close_for_target {
                    drop_speaker_rx_async(&mut speaker_rx);
                    speaker_rx_last_attempt = None;
                } else if need_close_for_default {
                    let cooled_down = speaker_rx_last_attempt.as_ref().is_none_or(|(t, at)| {
                        t != &spk_target || at.elapsed() >= Duration::from_secs(3)
                    });
                    if cooled_down && !speaker_rx_starting {
                        drop_speaker_rx_async(&mut speaker_rx);
                    }
                }
                if speaker_rx.is_none() && !speaker_rx_starting {
                    let backed_off = speaker_rx_last_attempt.as_ref().is_some_and(|(t, at)| {
                        t == &spk_target && at.elapsed() < Duration::from_secs(3)
                    });
                    if !backed_off {
                        speaker_rx_starting = true;
                        speaker_rx_last_attempt = Some((spk_target.clone(), Instant::now()));
                        let tx_done = ev_tx.clone();
                        let target_bg = spk_target.clone();
                        thread::spawn(move || {
                            let result = SpeakerPlayoutStream::start(&target_bg, spk_gain);
                            let _ = tx_done.send(InternalEvent::SpeakerRxStarted {
                                target: target_bg,
                                result,
                            });
                        });
                    }
                }
            } else if speaker_rx.is_some() {
                drop_speaker_rx_async(&mut speaker_rx);
                dirty = true;
            }

            // 3c. Volume keys act on the speaker you are hearing: kept here while this PC plays
            // a peer's sound, sent to the playing peer while this PC's sound plays there.
            capture_ctl
                .plays_peer_speaker
                .store(speaker_rx.is_some(), Ordering::Relaxed);
            capture_ctl
                .streams_speaker_to_peer
                .store(speaker_tx.is_some() && has_spk_key_peer, Ordering::Relaxed);
        }

        // Periodic Dual-Computer Live Log, Mic, Speaker & Webcam Inventory Sync (every 2.0 s)
        if last_diag_broadcast.elapsed() >= Duration::from_millis(2000) {
            last_diag_broadcast = Instant::now();
            let st = shared.lock().unwrap();
            let mut targets: BTreeMap<String, Sender<WireMsg>> = BTreeMap::new();
            for (pid, l) in &st.out_links {
                if (l.peer_caps & PROTO_CAPS_V050) != 0 {
                    targets.insert(pid.clone(), l.tx.clone());
                }
            }
            for (pid, l) in &st.in_links {
                if (l.peer_caps & PROTO_CAPS_V050) != 0 {
                    targets.entry(pid.clone()).or_insert_with(|| l.tx.clone());
                }
            }
            if !targets.is_empty() {
                let phys_mics: Vec<String> = audio_inventory
                    .input_devices
                    .iter()
                    .filter(|n| !audio_bridge::is_virtual_cable_name(n))
                    .cloned()
                    .collect();
                let cams: Vec<String> = camera_inventory
                    .devices
                    .iter()
                    .map(|d| d.friendly_name.clone())
                    .collect();
                let report = PeerDiagReport {
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    machine_name: st.config.machine_name.clone(),
                    mic_share_mode: st.config.mic_share_mode.as_str().to_string(),
                    mic_tx_active: mic_tx.is_some(),
                    mic_tx_device: mic_tx
                        .as_ref()
                        .map(|m| m.device_name.clone())
                        .unwrap_or_default(),
                    mic_rx_active: mic_rx.is_some(),
                    mic_rx_sink: mic_rx
                        .as_ref()
                        .map(|(m, _, _)| m.sink_name.clone())
                        .unwrap_or_default(),
                    default_mic_name: audio_inventory.default_mic_name.clone(),
                    virtual_mic_name: audio_inventory.virtual_mic_capture_name.clone(),
                    virtual_mic_is_default: audio_inventory.virtual_mic_is_default,
                    physical_mics: phys_mics,
                    mic_input_source: st.config.mic_input_source.clone(),
                    physical_speakers: audio_inventory.physical_speakers.clone(),
                    default_speaker_name: audio_inventory.default_speaker_name.clone(),
                    speaker_output_target: st.config.speaker_output_target.clone(),
                    speaker_rx_sink: speaker_rx
                        .as_ref()
                        .map(|(s, _, _)| s.sink_name.clone())
                        .unwrap_or_default(),
                    cameras: cams,
                    cam_input_source: st.config.cam_input_source.clone(),
                    mic_tx_level: mic_tx
                        .as_ref()
                        .map(|m| m.tx_level_pct.load(Ordering::Relaxed))
                        .unwrap_or(0),
                    mic_rx_level: mic_rx
                        .as_ref()
                        .map(|(m, _, _)| m.rx_level_pct.load(Ordering::Relaxed))
                        .unwrap_or(0),
                    mic_tx_error: mic_tx_error.clone(),
                    speaker_tx_active: speaker_tx.is_some(),
                    speaker_tx_local_muted: speaker_tx
                        .as_ref()
                        .is_some_and(|s| s.local_muted.load(Ordering::Relaxed)),
                    speaker_tx_level: speaker_tx
                        .as_ref()
                        .map(|s| s.tx_level_pct.load(Ordering::Relaxed))
                        .unwrap_or(0),
                    speaker_rx_active: speaker_rx.is_some(),
                    speaker_rx_level: speaker_rx
                        .as_ref()
                        .map(|(s, _, _)| s.rx_level_pct.load(Ordering::Relaxed))
                        .unwrap_or(0),
                    speaker_error: speaker_error.clone(),
                    cam_vcam_active: cam_vcam.lock().ok().is_some_and(|g| g.is_some()),
                    cam_rx_active: {
                        let rx_ms = cam_rx_last_at.load(Ordering::Relaxed);
                        rx_ms > 0 && monotonic_ms().saturating_sub(rx_ms) <= 2500
                    },
                    cam_error: cam_error.clone(),
                    audio_diag: local_audio_diag.clone(),
                    last_self_test: local_self_test.clone(),
                    logs: st.logs.iter().rev().take(40).rev().cloned().collect(),
                };
                for (_, tx) in targets {
                    let _ = tx.send(WireMsg::PeerDiag {
                        report: report.clone(),
                    });
                }
            }
        }

        // Periodic Multi-Path Continuity Fast-Lane Probes (every 1.4 s)
        if last_fast_probe.elapsed() >= Duration::from_millis(1400) {
            last_fast_probe = Instant::now();
            if let Some(ref sock) = fast_udp {
                let st = shared.lock().unwrap();
                if st.config.auto_direct_link && !st.out_links.is_empty() {
                    sync_udp_sessions(&st, &mut udp_sessions);
                    let now_us = qpc_origin.elapsed().as_micros() as u64;
                    for pid in st.out_links.keys() {
                        if let Some(sess) = udp_sessions.get_mut(pid) {
                            send_session_probes(sock, sess, now_us, &mut fast_pkt_scratch);
                        }
                    }
                }
            }
        }

        // Periodic path maintenance (every 4 s): detect plugged/unplugged USB-C & Ethernet cables,
        // re-advertise addresses, and migrate the reliable link by strict priority
        // **USB-C > Ethernet LAN > Wi-Fi Direct > Wi-Fi** (BLE stays discovery-only).
        if enable_live_io && last_path_scan.elapsed() >= Duration::from_secs(4) {
            last_path_scan = Instant::now();
            let fresh_ifaces = direct_radio::enumerate_local_ifaces();
            // Compare addresses & path kinds only — Wi-Fi link speed fluctuates constantly.
            let path_key = |v: &[direct_radio::LocalIface]| -> Vec<(String, u8, &'static str)> {
                v.iter().map(|i| (i.ip.clone(), i.prefix, i.tag)).collect()
            };
            let ifaces_changed = path_key(&fresh_ifaces) != path_key(&cached_ifaces);
            if !ifaces_changed {
                // Keep displayed link speeds fresh without logging or re-offering.
                cached_ifaces = fresh_ifaces.clone();
            }
            if ifaces_changed {
                cached_ifaces = fresh_ifaces;
                dirty = true;
            }
            let mut st = shared.lock().unwrap();
            if ifaces_changed {
                if fast_udp_port > 0 && st.config.auto_direct_link {
                    let offer =
                        build_direct_offer(fast_udp_port, enable_live_io, &wfd_ips, &wfd_ssid);
                    for l in st.out_links.values() {
                        let _ = l.tx.send(offer.clone());
                    }
                    for l in st.in_links.values() {
                        let _ = l.tx.send(offer.clone());
                    }
                }
                st.log(format!(
                    "Network paths changed: {}",
                    summarize_ifaces(&cached_ifaces)
                ));
            }

            let beam_busy = active_beam.is_some() || tx_live_drag.is_some();
            if !beam_busy {
                let now = Instant::now();
                let pref = st.config.transport_preference;
                let mut to_migrate: Vec<(String, String, String)> = Vec::new();
                for (pid, l) in &st.out_links {
                    let cur_kind = DirectPathKind::from_tag(&l.via_tag);
                    let cur_rank = cur_kind.effective_rank(pref);
                    let (Some(paths), Some(sess)) = (st.peer_paths.get(pid), udp_sessions.get(pid))
                    else {
                        continue;
                    };
                    // If currently on router Wi-Fi with no cable and no live WFD path yet, keep
                    // nudging Wi-Fi Direct association (initiator side) so it upgrades automatically.
                    let has_better_than_wifi = paths.iter().any(|(ip, tag)| {
                        DirectPathKind::from_tag(tag).priority_rank() < DirectPathKind::UdpLanVo.priority_rank()
                            && sess.has_live_path_to(ip)
                    });
                    if enable_live_io
                        && st.config.auto_direct_link
                        && !has_better_than_wifi
                        && pref != crate::config::TransportPreference::Wifi
                        && (st.config.machine_id < *pid
                            || pref == crate::config::TransportPreference::WifiDirect)
                        && let Some(pname) = st
                            .config
                            .peers
                            .iter()
                            .find(|p| &p.id == pid)
                            .map(|p| p.name.clone())
                            .filter(|n| !n.is_empty())
                    {
                        let _ = wfd_assoc_tx.send((pname, false));
                    }
                    if st.driving_peer.as_deref() == Some(pid.as_str())
                        || st.driven_by.as_ref().is_some_and(|(id, _)| id == pid)
                        || st.last_link_migration.get(pid).is_some_and(|nb| now < *nb)
                    {
                        continue;
                    }
                    if let Some((ip, tag)) = paths
                        .iter()
                        .filter(|(ip, tag)| {
                            let k = DirectPathKind::from_tag(tag);
                            k.effective_rank(pref) < cur_rank && sess.has_live_path_to(ip)
                        })
                        .min_by_key(|(_, tag)| DirectPathKind::from_tag(tag).effective_rank(pref))
                    {
                        to_migrate.push((pid.clone(), ip.clone(), tag.clone()));
                    }
                }
                for (pid, ip, tag) in to_migrate {
                    st.last_link_migration
                        .insert(pid.clone(), now + Duration::from_secs(20));
                    let name = st
                        .config
                        .peers
                        .iter()
                        .find(|p| p.id == pid)
                        .map(|p| p.display_name().to_string())
                        .unwrap_or_else(|| "peer".into());
                    if let Some(ctl) = st.out_links.get(&pid).and_then(|l| l.ctl.as_ref()) {
                        let _ = ctl.shutdown(std::net::Shutdown::Both);
                    }
                    st.log(format!(
                        "Moving link to {name} onto {} ({ip})",
                        DirectPathKind::from_tag(&tag).badge_label()
                    ));
                }
            }
        }

        // 5. Periodic cleanup & Snapshot publish for GPUI
        let live_meters =
            mic_tx.is_some() || mic_rx.is_some() || speaker_tx.is_some() || speaker_rx.is_some();
        let sync_interval = if live_meters {
            Duration::from_millis(70)
        } else if has_countdown {
            Duration::from_millis(120)
        } else {
            Duration::from_millis(400)
        };

        if dirty || last_snap_sync.elapsed() >= sync_interval {
            let mut st = shared.lock().unwrap();
            let mut timed_change = dirty || live_meters || has_countdown;
            if st
                .pair_host
                .as_ref()
                .is_some_and(|p| p.consumed || Instant::now() >= p.expires_at)
            {
                st.pair_host = None;
                timed_change = true;
            }
            if st
                .glow
                .as_ref()
                .is_some_and(|g| g.4.elapsed() >= Duration::from_millis(if g.3 { 280 } else { 140 }))
            {
                st.glow = None;
                timed_change = true;
            }
            let before_nearby = st.nearby.len();
            st.nearby
                .retain(|_, n| n.seen_at.elapsed() < Duration::from_secs(12));
            if st.nearby.len() != before_nearby {
                timed_change = true;
            }

            if timed_change {
                snap_rev = snap_rev.wrapping_add(1);
                let mut peer_status = BTreeMap::new();
                for p in &st.config.peers {
                    let out = st.out_links.get(&p.id);
                    let in_l = st.in_links.contains_key(&p.id);
                    let connected_out = out.is_some();
                    let accepts = out.is_some_and(|l| l.accepts);
                    let fast_target = if st.config.auto_direct_link && connected_out {
                        udp_sessions
                            .get_mut(&p.id)
                            .and_then(|s| s.live_fast_target())
                    } else {
                        None
                    };
                    let rtt_ms = fast_target
                        .map(|(_, _, u)| u as f32 / 1000.0)
                        .or_else(|| out.and_then(|l| l.rtt_us).map(|u| u as f32 / 1000.0));
                    let transport_badge = if let Some((_, kind, _)) = fast_target {
                        kind.badge_label().to_string()
                    } else if connected_out {
                        DirectPathKind::TcpLan.badge_label().to_string()
                    } else {
                        String::new()
                    };
                    let live_paths: Vec<(DirectPathKind, String, f32)> = udp_sessions
                        .get(&p.id)
                        .map(|s| {
                            s.live_paths()
                                .into_iter()
                                .map(|(sa, k, rtt)| (k, sa.ip().to_string(), rtt as f32 / 1000.0))
                                .collect()
                        })
                        .unwrap_or_default();
                    let (link_kind, link_ip) = out
                        .map(|l| (DirectPathKind::from_tag(&l.via_tag), l.via_ip.clone()))
                        .unwrap_or_default();
                    let status_text = if !p.send_enabled && !p.allow_drive {
                        "Directions off".into()
                    } else if st.driving_peer.as_deref() == Some(p.id.as_str()) {
                        "Controlling now".into()
                    } else if st.driven_by.as_ref().is_some_and(|(id, _)| id == &p.id) {
                        "Controlling this PC".into()
                    } else if connected_out && accepts {
                        "Connected · Ready".into()
                    } else if connected_out {
                        "Connected (receive-only)".into()
                    } else if in_l {
                        "Inbound link up".into()
                    } else {
                        "Reconnecting…".into()
                    };
                    peer_status.insert(
                        p.id.clone(),
                        PeerRuntimeStatus {
                            connected_out,
                            connected_in: in_l,
                            accepts_input: accepts,
                            rtt_ms,
                            status_text,
                            transport_badge,
                            monitors: out.map(|l| l.monitors.clone()).unwrap_or_default(),
                            proto_caps: out
                                .map(|l| l.peer_caps)
                                .or_else(|| st.in_links.get(&p.id).map(|l| l.peer_caps))
                                .unwrap_or(0),
                            link_kind,
                            link_ip,
                            fast_kind: fast_target.map(|(_, k, _)| k),
                            live_paths,
                        },
                    );
                }

                let nearby: Vec<NearbyLaptop> = st
                    .nearby
                    .values()
                    .filter(|n| {
                        n.machine_id
                            .as_ref()
                            .is_none_or(|id| !st.config.peers.iter().any(|p| &p.id == id))
                    })
                    .map(|n| NearbyLaptop {
                        name: n.name.clone(),
                        host: n.host.clone(),
                        port: n.port,
                        pair_id: n.pair_id.clone(),
                        machine_id: n.machine_id.clone(),
                        last_seen_secs_ago: n.seen_at.elapsed().as_secs(),
                        via_ble: n.via_ble,
                        wfd_active: n.wfd_active,
                        rssi_dbm: n.rssi_dbm,
                    })
                    .collect();

                let active_pair_code = st.pair_host.as_ref().map(|p| PairSessionView {
                    pin: p.pin.clone(),
                    pair_id: p.pair_id.clone(),
                    seconds_left: p.expires_at.saturating_duration_since(Instant::now()).as_secs(),
                });

                let active_glow =
                    st.glow
                        .as_ref()
                        .map(|(side, mon, pressure, flash, _)| ActiveGlow {
                            side: *side,
                            monitor: *mon,
                            pressure: *pressure,
                            flash: *flash,
                        });

                let pair_notice = st
                    .pair_notice
                    .as_ref()
                    .filter(|(_, _, at)| at.elapsed() < Duration::from_secs(10))
                    .map(|(ok, msg, _)| (*ok, msg.clone()));

                if let Ok(mut snap) = snapshot.write() {
                    snap.revision = snap_rev;
                    snap.config = st.config.clone();
                    snap.local_monitors = cached_monitors.clone();
                    snap.local_ifaces = cached_ifaces.clone();
                    snap.driving_peer = st.driving_peer.clone();
                    snap.driven_by_peer = st.driven_by.as_ref().map(|(id, _)| id.clone());
                    snap.peer_status = peer_status;
                    snap.nearby = nearby;
                    snap.active_pair_code = active_pair_code;
                    snap.pair_notice = pair_notice;
                    snap.active_glow = active_glow;
                    snap.audio_inventory = audio_inventory.clone();
                    snap.mic_tx_active = mic_tx.is_some();
                    snap.mic_tx_device = mic_tx
                        .as_ref()
                        .map(|m| m.device_name.clone())
                        .unwrap_or_default();
                    snap.mic_tx_level = mic_tx
                        .as_ref()
                        .map(|m| m.tx_level_pct.load(Ordering::Relaxed))
                        .unwrap_or(0);
                    snap.mic_rx_active = mic_rx.is_some();
                    snap.mic_rx_sink = mic_rx
                        .as_ref()
                        .map(|(m, _, _)| m.sink_name.clone())
                        .unwrap_or_default();
                    snap.mic_rx_is_virtual_cable = mic_rx
                        .as_ref()
                        .is_some_and(|(m, _, _)| m.is_virtual_cable);
                    snap.mic_rx_level = mic_rx
                        .as_ref()
                        .map(|(m, _, _)| m.rx_level_pct.load(Ordering::Relaxed))
                        .unwrap_or(0);
                    snap.camera_inventory = camera_inventory.clone();
                    snap.cam_tx_active = cam_tx.is_some();
                    snap.cam_tx_device = cam_tx
                        .as_ref()
                        .map(|c| c.device_name.clone())
                        .unwrap_or_default();
                    snap.cam_tx_fps_x10 = cam_tx
                        .as_ref()
                        .map(|c| c.tx_fps_x10.load(Ordering::Relaxed))
                        .unwrap_or(0);
                    let (vcam_on, vcam_name) = cam_vcam
                        .lock()
                        .ok()
                        .and_then(|g| g.as_ref().map(|(_, s)| (true, s.friendly_name.clone())))
                        .unwrap_or((false, String::new()));
                    snap.cam_vcam_active = vcam_on;
                    snap.cam_vcam_name = vcam_name;
                    snap.cam_rx_in_demand = cam_rx_in_demand;
                    let rx_ms = cam_rx_last_at.load(Ordering::Relaxed);
                    snap.cam_rx_active =
                        rx_ms > 0 && monotonic_ms().saturating_sub(rx_ms) <= 2500;
                    snap.cam_error = cam_error.clone();
                    snap.speaker_tx_active = speaker_tx.is_some();
                    snap.speaker_tx_mode = speaker_tx
                        .as_ref()
                        .map(|s| s.capture_mode.clone())
                        .unwrap_or_default();
                    snap.speaker_tx_level = speaker_tx
                        .as_ref()
                        .map(|s| s.tx_level_pct.load(Ordering::Relaxed))
                        .unwrap_or(0);
                    snap.speaker_tx_local_muted = speaker_tx
                        .as_ref()
                        .is_some_and(|s| s.local_muted.load(Ordering::Relaxed));
                    snap.speaker_rx_active = speaker_rx.is_some();
                    snap.speaker_rx_sink = speaker_rx
                        .as_ref()
                        .map(|(s, _, _)| s.sink_name.clone())
                        .unwrap_or_default();
                    snap.speaker_rx_level = speaker_rx
                        .as_ref()
                        .map(|(s, _, _)| s.rx_level_pct.load(Ordering::Relaxed))
                        .unwrap_or(0);
                    snap.speaker_error = speaker_error.clone();
                    snap.ble_radio_active = ble_radio_active;
                    snap.wfd_radio_active = wfd_radio_active;
                    snap.wfd_ssid = wfd_ssid.clone();
                    let any_cable_live = snap.peer_status.values().any(|ps| {
                        ps.connected_out
                            && (ps.fast_kind.is_some_and(|k| k.is_cable()) || ps.link_kind.is_cable())
                    });
                    snap.wfd_status = if any_cable_live
                        && !wfd_status_text.starts_with("Connected")
                        && !wfd_status_text.is_empty()
                    {
                        "Standby (faster cable link active)".into()
                    } else {
                        wfd_status_text.clone()
                    };
                    snap.fast_udp_port = fast_udp_port;
                    snap.pointer_calib_x1000 =
                        capture_ctl.calibrated_gain_x1000.load(Ordering::Relaxed);
                    snap.edge_drop_portal = edge_drop_portal.clone();
                    // When native Windows `SHDoDragDrop` (`rx_ole_drag`) is active, Windows Shell already
                    // renders the genuine native folder/file drag handle at the cursor — suppress any extra
                    // popup card below the drag handle so it looks 100% identical to same-PC multi-monitor drag!
                    snap.live_drag_ghost = if rx_ole_drag.is_some() {
                        None
                    } else {
                        rx_live_drag.as_ref().map(|(g, _, _)| g.clone())
                    };
                    snap.active_beam = active_beam.clone();
                    snap.recent_transfers = recent_transfers.clone();
                    snap.peer_diags = peer_diags.clone();
                    snap.local_audio_diag = local_audio_diag.clone();
                    snap.local_self_test = local_self_test.clone();
                    snap.logs = st.logs.clone();
                }
            }
            last_snap_sync = Instant::now();
        }

        // Wait on OS futex doorbell (`0.008 ms` instant wakeup on any mouse/key/network event, 0% idle CPU!)
        if pending_cev.is_none() && pending_ev.is_none() {
            let wait = if has_countdown || live_meters || has_active_peers {
                Duration::from_millis(80)
            } else {
                Duration::from_millis(300)
            };
            let _ = wake_rx.recv_timeout(wait);
        }
    }
}

fn sync_udp_sessions(st: &SharedCore, sessions: &mut BTreeMap<String, UdpPeerSession>) {
    sessions.retain(|pid, sess| {
        st.config.peers.iter().any(|p| {
            &p.id == pid && crypto::constant_time_eq(&crypto::key_id_from_token(&p.token), &sess.key_id)
        })
    });
    for p in &st.config.peers {
        if !sessions.contains_key(&p.id)
            && let Some(sess) = UdpPeerSession::from_token(&p.token, &st.config.machine_id, &p.id)
        {
            sessions.insert(p.id.clone(), sess);
        }
        if let Some(sess) = sessions.get_mut(&p.id) {
            sess.set_preference(st.config.transport_preference);
        }
    }
}

/// Store the authoritative address list a paired laptop advertised (`DirectLinkOffer`),
/// preserving any active Wi-Fi Direct endpoint discovered locally via WinRT.
fn remember_peer_paths(st: &mut SharedCore, peer_id: &str, candidates: &[(String, String)]) {
    let mut list: Vec<(String, String)> = candidates
        .iter()
        .filter(|(ip, _)| !ip.is_empty() && ip != "127.0.0.1")
        .cloned()
        .collect();
    if let Some(prev) = st.peer_paths.get(peer_id) {
        for (ip, tag) in prev {
            if tag == "wfd" && !list.iter().any(|(x, _)| x == ip) {
                list.push((ip.clone(), tag.clone()));
            }
        }
    }
    list.sort_by_key(|(_, t)| DirectPathKind::from_tag(t).priority_rank());
    list.truncate(8);
    if !list.is_empty() {
        st.peer_paths.insert(peer_id.to_string(), list);
    }
}

/// Infer which medium a remote address is reachable over from our own interface subnets.
fn infer_remote_tag(remote_ip: &str, ifaces: &[direct_radio::LocalIface]) -> &'static str {
    let Ok(rip) = remote_ip.parse::<Ipv4Addr>() else {
        return "udp_lan";
    };
    for i in ifaces {
        if let Ok(lip) = i.ip.parse::<Ipv4Addr>()
            && i.prefix > 0
            && i.prefix <= 32
        {
            let mask: u32 = u32::MAX << (32 - i.prefix as u32);
            if (u32::from(lip) & mask) == (u32::from(rip) & mask) {
                return i.tag;
            }
        }
    }
    "udp_lan"
}

fn summarize_ifaces(ifaces: &[direct_radio::LocalIface]) -> String {
    if ifaces.is_empty() {
        return "no active network adapters".into();
    }
    ifaces
        .iter()
        .map(|i| format!("{} {}", i.kind().short_label(), i.ip))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn build_direct_offer(
    fast_udp_port: u16,
    enable_live_io: bool,
    wfd_ips: &[String],
    wfd_ssid: &str,
) -> WireMsg {
    let candidates = if enable_live_io {
        direct_radio::enumerate_local_candidate_ips(wfd_ips)
    } else {
        vec![("127.0.0.1".into(), "udp_lan".into())]
    };
    WireMsg::DirectLinkOffer {
        udp_port: fast_udp_port,
        candidates,
        wfd_ssid: wfd_ssid.to_string(),
    }
}

fn send_session_probes(
    sock: &UdpSocket,
    sess: &mut UdpPeerSession,
    now_us: u64,
    scratch: &mut Vec<u8>,
) {
    let targets: Vec<(SocketAddr, DirectPathKind)> = sess
        .candidates
        .iter()
        .map(|&(sa, kind, _, _)| (sa, kind))
        .collect();
    for (sa, kind) in targets {
        let probe = encode_fast_probe(now_us, kind);
        if sess.seal_datagram(&probe, scratch) {
            let _ = sock.send_to(scratch, sa);
        }
    }
}

/// Returns `true` only when streaming microphone audio to `peer_id` CANNOT trigger loudspeaker echo:
/// either the peer runs `v0.5.1+` (`PROTO_CAPS_NO_SPEAKER_ECHO`, which never opens physical speakers)
/// OR `PeerDiag` confirmed that the peer already has a Virtual Microphone Cable installed!
fn peer_safe_from_speaker_echo(
    peer_id: &str,
    peer_caps: u32,
    peer_diags: &BTreeMap<String, PeerDiagReport>,
) -> bool {
    if (peer_caps & PROTO_CAPS_NO_SPEAKER_ECHO) != 0 {
        return true;
    }
    peer_diags
        .get(peer_id)
        .is_some_and(|d| d.virtual_mic_name.is_some())
}

/// Applies a default-mic decision off the coordinator thread, then refreshes the inventory.
fn apply_mic_action(action: MicAction, ev_tx: &Sender<InternalEvent>) {
    let job: Box<dyn FnOnce() + Send> = match action {
        MicAction::None => return,
        MicAction::SelectVirtual(id) => Box::new(move || {
            let _ = audio_bridge::set_windows_default_microphone(&id);
        }),
        MicAction::Restore(roles) => Box::new(move || {
            let _ = audio_bridge::set_windows_default_mic_roles(&roles);
        }),
    };
    let tx_inv = ev_tx.clone();
    thread::spawn(move || {
        job();
        let inv = audio_bridge::probe_audio_inventory();
        let _ = tx_inv.send(InternalEvent::AudioInventoryReady(inv));
    });
}

/// Keeps the user's own mics in settings while the WinGlide mic is selected, so a crash or a
/// reload can still give them back.
fn persist_saved_mics(shared: &Arc<Mutex<SharedCore>>, policy: &MicDefaultPolicy) {
    let want = policy.saved().cloned();
    let mut st = shared.lock().unwrap();
    if st.config.saved_default_mics != want {
        st.config.saved_default_mics = want;
        let _ = st.config.save_to(&st.settings_path);
    }
}

/// On quit: puts the user's own mics back right away, on this thread.
fn restore_mics_on_exit(
    policy: &mut MicDefaultPolicy,
    inventory: &AudioInventory,
    shared: &Arc<Mutex<SharedCore>>,
) {
    if let MicAction::Restore(roles) = policy.on_exit(
        inventory.virtual_mic_capture_id.as_deref(),
        &inventory.default_mic_roles,
    ) {
        let _ = audio_bridge::set_windows_default_mic_roles(&roles);
    }
    persist_saved_mics(shared, policy);
}

fn route_incoming_audio(
    target_mode: &str,
    sample_rate: u16,
    samples: &[i16],
    mic_rx: &mut Option<(MicPlayoutStream, String, Instant)>,
    last_attempt: &mut Option<(String, Instant)>,
) {
    let reopen = mic_rx
        .as_ref()
        .is_none_or(|(_, cur_mode, _)| cur_mode != target_mode);
    if reopen {
        let backed_off = last_attempt.as_ref().is_some_and(|(prev_m, at)| {
            prev_m == target_mode && at.elapsed() < Duration::from_millis(3500)
        });
        if backed_off {
            return;
        }
        *last_attempt = Some((target_mode.to_string(), Instant::now()));
        *mic_rx = MicPlayoutStream::start(target_mode)
            .ok()
            .map(|s| (s, target_mode.to_string(), Instant::now()));
    }
    if let Some((playout, _, last_at)) = mic_rx.as_mut() {
        *last_at = Instant::now();
        playout.push_remote_frame(sample_rate.max(8_000) as u32, samples);
    }
}

fn drop_speaker_rx_async(slot: &mut Option<(SpeakerPlayoutStream, String, Instant)>) {
    if let Some(old) = slot.take() {
        thread::spawn(move || drop(old));
    }
}

fn route_incoming_speaker(
    _target_speaker: &str,
    gain_pct: u16,
    sample_rate: u16,
    channels: u8,
    samples: &[i16],
    speaker_rx: &mut Option<(SpeakerPlayoutStream, String, Instant)>,
    _last_attempt: &mut Option<(String, Instant)>,
) {
    // Section 3b opens `speaker_rx` asynchronously on a worker thread whenever a peer shares its
    // speaker; never synchronously call `SpeakerPlayoutStream::start` inside the UDP/TCP hot path.
    if let Some((playout, _, last_at)) = speaker_rx.as_mut() {
        *last_at = Instant::now();
        playout.set_gain_pct(gain_pct);
        playout.push_remote_frame(sample_rate.max(8_000) as u32, channels.max(1), samples);
    }
}

fn pick_shortcut_peer(st: &SharedCore) -> Option<String> {
    if let Some(last) = &st.last_target_peer
        && st.out_links.get(last).is_some_and(|l| l.accepts)
    {
        return Some(last.clone());
    }
    st.config
        .peers
        .iter()
        .find(|p| p.send_enabled && st.out_links.get(&p.id).is_some_and(|l| l.accepts))
        .map(|p| p.id.clone())
}

#[allow(clippy::too_many_arguments)]
fn start_driving_peer(
    st: &mut SharedCore,
    peer_id: &str,
    arrival_side: Option<Side>,
    offset: f32,
    owner_dpi: u32,
    capture_ctl: &Arc<CaptureControl>,
    clipboard_worker: &ClipboardWorker,
    ev_tx: &Sender<InternalEvent>,
    enable_live_io: bool,
) {
    if st.config.paused {
        return;
    }
    if !st.out_links.get(peer_id).is_some_and(|l| l.accepts) {
        return;
    }
    st.route_counter += 1;
    let route = st.route_counter;
    let reach = st.connected_reachable_peers(peer_id);

    if let Some(link) = st.out_links.get(peer_id) {
        let _ = link.tx.send(WireMsg::Focus {
            route,
            target: peer_id.to_string(),
            arrival_side,
            offset,
            resistance_px: st.config.resistance_px,
            owner_dpi,
            reach,
        });
    }

    if st.config.clipboard_sync {
        let tx_cb = ev_tx.clone();
        let pid_cb = peer_id.to_string();
        clipboard_worker.capture_async(peer_id.to_string(), move |pid, payload| {
            let _ = tx_cb.send(InternalEvent::ClipboardCaptured {
                peer_id: pid,
                payload,
                via_inbound: false,
            });
        });
        if enable_live_io && st.config.sync_clipboard_files {
            let tx_cf = ev_tx.clone();
            thread::spawn(move || {
                let paths = file_beam::read_clipboard_hdrop();
                if !paths.is_empty() {
                    let h = file_beam::hash_path_list(&paths);
                    let _ = tx_cf.send(InternalEvent::ClipboardFilesCaptured {
                        peer_id: pid_cb,
                        hash: h,
                        paths,
                    });
                }
            });
        }
    }

    st.driving_peer = Some(peer_id.to_string());
    st.last_target_peer = Some(peer_id.to_string());
    st.frac_x = 0.0;
    st.frac_y = 0.0;
    capture_ctl.set_redirecting(true);
}

fn find_edge_drop_portal(
    st: &SharedCore,
    monitors: &[MonitorRect],
    pos: (i32, i32),
) -> Option<EdgeDropPortal> {
    use crate::edge::at_outer_edge_scoped;
    for peer in &st.config.peers {
        let Some(side) = peer.side else {
            continue;
        };
        if !peer.send_enabled || !st.out_links.get(&peer.id).is_some_and(|l| l.accepts) {
            continue;
        }
        for (idx, m) in monitors.iter().enumerate() {
            if let Some(req_m) = peer.source_monitor
                && req_m != idx
            {
                continue;
            }
            if pos.0 < m.x - 4 || pos.0 > m.right() + 4 || pos.1 < m.y - 4 || pos.1 > m.bottom() + 4 {
                continue;
            }
            let (near, wall_probe) = match side {
                Side::Left => ((pos.0 - m.x).abs() <= 56, (m.x, pos.1.clamp(m.y, m.bottom()))),
                Side::Right => (
                    (pos.0 - m.right()).abs() <= 56,
                    (m.right(), pos.1.clamp(m.y, m.bottom())),
                ),
                Side::Top => ((pos.1 - m.y).abs() <= 56, (pos.0.clamp(m.x, m.right()), m.y)),
                Side::Bottom => (
                    (pos.1 - m.bottom()).abs() <= 56,
                    (pos.0.clamp(m.x, m.right()), m.bottom()),
                ),
            };
            if near && at_outer_edge_scoped(monitors, wall_probe, side, Some(idx)) {
                return Some(EdgeDropPortal {
                    peer_id: peer.id.clone(),
                    peer_name: peer.display_name().to_string(),
                    side,
                    monitor: *m,
                    cursor_pos: pos,
                    dest_label: st.config.beam_dest.label().to_string(),
                });
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn spawn_beam_sender(
    transfer_id: u64,
    peer_name: String,
    my_name: String,
    paths: Vec<PathBuf>,
    is_clipboard: bool,
    is_live_drag: bool,
    is_app_update: bool,
    cancel_flag: Arc<AtomicBool>,
    out_tx: Sender<WireMsg>,
    ev_tx: Sender<InternalEvent>,
) {
    thread::Builder::new()
        .name("winglide-beam-tx".into())
        .spawn(move || {
            let max_b = if is_clipboard {
                MAX_CLIPBOARD_FILES_BYTES
            } else {
                MAX_BEAM_TOTAL_BYTES
            };
            let manifest = match file_beam::collect_beam_manifest(&paths, max_b) {
                Ok(m) => m,
                Err(e) => {
                    if !is_clipboard {
                        let _ = ev_tx.send(InternalEvent::BeamTxFailed(e));
                    }
                    return;
                }
            };
            if is_live_drag
                && out_tx
                    .send(WireMsg::LiveDragEnter {
                        transfer_id,
                        from_name: my_name.clone(),
                        title: manifest.title.clone(),
                        file_count: manifest.file_count,
                        total_bytes: manifest.total_bytes,
                        is_folder: manifest.is_folder,
                        root_entries: manifest.root_entries.clone(),
                    })
                    .is_err()
            {
                return;
            }
            if out_tx
                .send(WireMsg::BeamStart {
                    transfer_id,
                    from_name: my_name,
                    title: manifest.title.clone(),
                    file_count: manifest.file_count,
                    total_bytes: manifest.total_bytes,
                    is_folder: manifest.is_folder,
                    is_clipboard,
                    is_live_drag,
                    is_app_update,
                })
                .is_err()
            {
                return;
            }

            let mut done_bytes: u64 = 0;
            let mut chunk_idx: u64 = 0;
            let mut last_prog = Instant::now() - Duration::from_millis(200);
            // Use 16 KiB chunks + micro-yield so Focus/Switch/Key/MouseButton NEVER wait behind file transfers!
            let mut buf = vec![0u8; BEAM_CHUNK_BYTES];

            for item in &manifest.items {
                if cancel_flag.load(Ordering::Relaxed) {
                    let _ = out_tx.send(WireMsg::BeamCancel {
                        transfer_id,
                        reason: "Cancelled".into(),
                    });
                    return;
                }
                match item {
                    ManifestItem::Dir { rel_path } => {
                        if out_tx
                            .send(WireMsg::BeamDir {
                                transfer_id,
                                rel_path: rel_path.clone(),
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    ManifestItem::File {
                        rel_path,
                        abs_path,
                        size,
                    } => {
                        let Ok(mut f) = std::fs::File::open(abs_path) else {
                            let _ = out_tx.send(WireMsg::BeamCancel {
                                transfer_id,
                                reason: "File read error".into(),
                            });
                            let _ = ev_tx.send(InternalEvent::BeamTxFailed(format!(
                                "Could not read {}",
                                abs_path.display()
                            )));
                            return;
                        };
                        if *size == 0 {
                            let _ = out_tx.send(WireMsg::BeamChunk {
                                transfer_id,
                                rel_path: rel_path.clone(),
                                data: Vec::new(),
                            });
                            continue;
                        }
                        loop {
                            if cancel_flag.load(Ordering::Relaxed) {
                                let _ = out_tx.send(WireMsg::BeamCancel {
                                    transfer_id,
                                    reason: "Cancelled".into(),
                                });
                                return;
                            }
                            let Ok(n) = f.read(&mut buf) else {
                                break;
                            };
                            if n == 0 {
                                break;
                            }
                            if out_tx
                                .send(WireMsg::BeamChunk {
                                    transfer_id,
                                    rel_path: rel_path.clone(),
                                    data: buf[..n].to_vec(),
                                })
                                .is_err()
                            {
                                return;
                            }
                            done_bytes = done_bytes.saturating_add(n as u64);
                            chunk_idx += 1;
                            if chunk_idx % 4 == 0 {
                                thread::sleep(Duration::from_millis(1));
                            }
                            if !is_clipboard && last_prog.elapsed() >= Duration::from_millis(90) {
                                last_prog = Instant::now();
                                let _ = ev_tx.send(InternalEvent::BeamTxProgress(
                                    TransferProgressView {
                                        transfer_id,
                                        peer_name: peer_name.clone(),
                                        title: manifest.title.clone(),
                                        done_bytes,
                                        total_bytes: manifest.total_bytes,
                                        file_count: manifest.file_count,
                                        sending: true,
                                    },
                                ));
                            }
                        }
                    }
                }
            }

            let _ = out_tx.send(WireMsg::BeamComplete { transfer_id });
            if !is_clipboard {
                let _ = ev_tx.send(InternalEvent::BeamTxCompleted(CompletedTransferView {
                    transfer_id,
                    peer_name,
                    title: manifest.title,
                    file_count: manifest.file_count,
                    total_bytes: manifest.total_bytes,
                    is_folder: manifest.is_folder,
                    sent_by_me: true,
                    is_app_update,
                    primary_path: paths.first().cloned().unwrap_or_default(),
                }));
            }
        })
        .ok();
}

fn cancel_tx_live_drag(
    st: &SharedCore,
    tx_live_drag: &mut Option<(String, u64, Arc<AtomicBool>, Vec<PathBuf>)>,
) {
    if let Some((pid, tid, cflag, _)) = tx_live_drag.take() {
        cflag.store(true, Ordering::Relaxed);
        if let Some(link) = st.out_links.get(&pid) {
            let _ = link.tx.send(WireMsg::LiveDragCancel { transfer_id: tid });
        }
    }
}

fn finalize_received_transfer(
    st: &mut SharedCore,
    peer_id: &str,
    done: CompletedTransferView,
    committed: Vec<PathBuf>,
    is_cb: bool,
    enable_live_io: bool,
    recent_transfers: &mut VecDeque<CompletedTransferView>,
    target_label: Option<&str>,
) {
    if enable_live_io && !committed.is_empty() {
        // Record received paths hash BEFORE writing to clipboard so crossing back NEVER ping-pongs the file!
        let h = file_beam::hash_path_list(&committed);
        st.last_hdrop_hash_by_peer.insert(peer_id.to_string(), h);
        let _ = file_beam::write_clipboard_hdrop(&committed);
    }
    let kind_word = if done.is_folder { "folder" } else { "file" };
    let where_str = target_label
        .map(|l| format!(" into {l}"))
        .unwrap_or_default();
    let summary = format!(
        "Received {kind_word} '{}' ({} file{}, {}) from {}{where_str}",
        done.title,
        done.file_count,
        if done.file_count == 1 { "" } else { "s" },
        file_beam::format_bytes(done.total_bytes),
        done.peer_name
    );
    st.log(summary.clone());
    if enable_live_io && !is_cb {
        file_beam::show_windows_tray_notification(
            "WinGlide · Folder & File Drop",
            &format!("{summary} — saved to {}", done.primary_path.display()),
        );
    }
    recent_transfers.push_front(done);
    while recent_transfers.len() > 8 {
        recent_transfers.pop_back();
    }
}

fn notify_peers_speaker_stopped(st: &SharedCore) {
    let mut targets: BTreeMap<String, Sender<WireMsg>> = BTreeMap::new();
    for (pid, l) in &st.out_links {
        if (l.peer_caps & PROTO_CAPS_V010_SPEAKER) != 0 {
            targets.insert(pid.clone(), l.tx.clone());
        }
    }
    for (pid, l) in &st.in_links {
        if (l.peer_caps & PROTO_CAPS_V010_SPEAKER) != 0 {
            targets.entry(pid.clone()).or_insert_with(|| l.tx.clone());
        }
    }
    for tx in targets.into_values() {
        let _ = tx.send(WireMsg::RequestRemoteSpeaker {
            ask_peer_to_stream: false,
            stream_to_peer: false,
        });
    }
}

/// Keep an active speaker TX loopback stream alive across brief (< 4 s) link migrations/reconnections
/// so the local speaker does not momentarily unmute and blast sound while the link switches paths.
fn should_keep_speaker_tx(
    mode: SpeakerShareMode,
    paused: bool,
    has_peer: bool,
    lost_since: Option<Instant>,
    now: Instant,
) -> bool {
    if paused || mode != SpeakerShareMode::StreamToPeer {
        return false;
    }
    if has_peer {
        return true;
    }
    lost_since.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(4))
}

fn spawn_local_audio_action(action: &str, ev_tx: &Sender<InternalEvent>, from_remote: bool) {
    let act = action.to_string();
    let tx = ev_tx.clone();
    let _ = thread::Builder::new()
        .name("winglide-audio-action".into())
        .spawn(move || {
            let prefix = if from_remote { "Remote " } else { "" };
            let (self_test, log_msg) = match act.as_str() {
                "run_mic_selftest" => {
                    let res = audio_bridge::run_vcable_loopback_selftest();
                    (Some(res.clone()), Some(format!("{prefix}Mic Self-Test: {res}")))
                }
                "repair_audio" => {
                    let res = audio_bridge::repair_vcable_audio_now();
                    (None, Some(format!("{prefix}Audio Repair: {res}")))
                }
                "unmute_speaker" => {
                    let msg = match audio_bridge::unmute_default_physical_speaker() {
                        Ok(name) => format!("{prefix}Unmuted speaker '{name}'"),
                        Err(e) => format!("{prefix}Unmute speaker failed: {e}"),
                    };
                    (None, Some(msg))
                }
                "refresh_diag" => (None, None),
                other => (None, Some(format!("Unknown audio action '{other}'"))),
            };
            let inv = audio_bridge::probe_audio_inventory();
            let diag_lines = audio_bridge::collect_audio_endpoint_diagnostics();
            let _ = tx.send(InternalEvent::AudioActionCompleted {
                inv: Some(inv),
                diag_lines,
                self_test,
                log_msg,
            });
        });
}

fn record_peer_diag(
    st: &SharedCore,
    peer_id: &str,
    report: PeerDiagReport,
    peer_diags: &mut BTreeMap<String, PeerDiagReport>,
) {
    if let Some(dir) = st.settings_path.parent() {
        let mut text = format!(
            "=== WinGlide Remote Peer Diagnostics: {} (v{}) ===\n\
             Mic Share Mode: {} | TX={} ({}, lvl={}) | RX={} ({}, lvl={}){}\n\
             OS Default Mic: {} | Virtual Mic: {} (default={})\n\
             Speaker: TX={} (muted={}, lvl={}) | RX={} ({}, lvl={}){}\n\
             Webcam: VCam={} | RX={}{}\n",
            report.machine_name,
            report.version,
            report.mic_share_mode,
            report.mic_tx_active,
            report.mic_tx_device,
            report.mic_tx_level,
            report.mic_rx_active,
            report.mic_rx_sink,
            report.mic_rx_level,
            if report.mic_tx_error.is_empty() {
                String::new()
            } else {
                format!(" | mic_err={}", report.mic_tx_error)
            },
            report.default_mic_name,
            report.virtual_mic_name.as_deref().unwrap_or("not installed"),
            report.virtual_mic_is_default,
            report.speaker_tx_active,
            report.speaker_tx_local_muted,
            report.speaker_tx_level,
            report.speaker_rx_active,
            report.speaker_rx_sink,
            report.speaker_rx_level,
            if report.speaker_error.is_empty() {
                String::new()
            } else {
                format!(" | spk_err={}", report.speaker_error)
            },
            report.cam_vcam_active,
            report.cam_rx_active,
            if report.cam_error.is_empty() {
                String::new()
            } else {
                format!(" | cam_err={}", report.cam_error)
            },
        );
        if !report.last_self_test.is_empty() {
            text.push_str(&format!("Last Self-Test: {}\n", report.last_self_test));
        }
        if !report.audio_diag.is_empty() {
            text.push_str("\n--- Remote Audio Endpoints ---\n");
            for ep in &report.audio_diag {
                text.push_str(ep);
                text.push('\n');
            }
        }
        text.push_str("\n--- Recent Remote Activity Log ---\n");
        for l in &report.logs {
            text.push_str(l);
            text.push('\n');
        }
        config::write_peer_diag_snapshot(dir, &report.machine_name, &text);
    }
    peer_diags.insert(peer_id.to_string(), report);
}

fn end_driving(st: &mut SharedCore, capture_ctl: &Arc<CaptureControl>) {
    capture_ctl.set_redirecting(false);
    let Some(old_peer) = st.driving_peer.take() else {
        return;
    };
    st.route_counter += 1;
    let route = st.route_counter;
    let my_id = st.config.machine_id.clone();
    if let Some(link) = st.out_links.get(&old_peer) {
        let _ = link.tx.send(WireMsg::Focus {
            route,
            target: my_id,
            arrival_side: None,
            offset: 0.5,
            resistance_px: st.config.resistance_px,
            owner_dpi: 96,
            reach: Vec::new(),
        });
    }
}

fn end_driven(st: &mut SharedCore, driver: &Arc<dyn InputDriver>, notify_owner: bool) {
    driver.release_all_injected();
    let Some((owner_id, route)) = st.driven_by.take() else {
        return;
    };
    st.driven_reach.clear();
    if notify_owner
        && let Some(in_l) = st.in_links.get(&owner_id)
    {
        let _ = in_l.tx.send(WireMsg::Switch {
            route,
            next: owner_id,
            arrival_side: None,
            offset: 0.5,
        });
    }
}

fn refresh_driven_reach(st: &mut SharedCore, owner_dpi: u32) {
    let Some(active) = st.driving_peer.clone() else {
        return;
    };
    st.route_counter += 1;
    let route = st.route_counter;
    let reach = st.connected_reachable_peers(&active);
    if let Some(link) = st.out_links.get(&active) {
        let _ = link.tx.send(WireMsg::Focus {
            route,
            target: active,
            arrival_side: None,
            offset: 0.5,
            resistance_px: st.config.resistance_px,
            owner_dpi,
            reach,
        });
    }
}

fn apply_incoming_arrangement(
    st: &mut SharedCore,
    peer_id: &str,
    side_facing_me: Option<Side>,
    set_at: u64,
    by: &str,
    paired_ids: Vec<String>,
) {
    let mirrored = side_facing_me.map(Side::opposite);
    let mut changed = false;
    if let Some(peer) = st.config.peers.iter_mut().find(|p| p.id == peer_id) {
        peer.paired_with = paired_ids;
        let newer = set_at > peer.side_set_at
            || (set_at == peer.side_set_at && by > peer.side_by.as_str());
        if newer && peer.side != mirrored {
            peer.side = mirrored;
            peer.side_set_at = set_at;
            peer.side_by = by.to_string();
            changed = true;
        }
    }
    if changed {
        // Ensure no other peer shares `mirrored`
        if let Some(ms) = mirrored {
            for other in &mut st.config.peers {
                if other.id != peer_id && other.side == Some(ms) {
                    other.side = None;
                }
            }
        }
        let _ = st.config.save_to(&st.settings_path);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_inbound_peer_msg(
    st: &mut SharedCore,
    peer_id: &str,
    msg: WireMsg,
    driver: &Arc<dyn InputDriver>,
    monitors: &[MonitorRect],
    local_cursor_dpi: u32,
    driven_edge: &mut EdgeEngine,
    highest_in_seq: &mut u64,
    last_ack_sent: &mut Instant,
    clipboard_worker: &ClipboardWorker,
    ev_tx: &Sender<InternalEvent>,
    mic_rx: &mut Option<(MicPlayoutStream, String, Instant)>,
    mic_rx_last_attempt: &mut Option<(String, Instant)>,
    speaker_rx: &mut Option<(SpeakerPlayoutStream, String, Instant)>,
    speaker_rx_last_attempt: &mut Option<(String, Instant)>,
    rx_live_drag: &mut Option<(LiveDragGhost, Option<Instant>, Instant)>,
    enable_live_io: bool,
) {
    match msg {
        WireMsg::Arrangement {
            side_facing_you,
            set_at,
            by,
            paired_ids,
        } => {
            apply_incoming_arrangement(st, peer_id, side_facing_you, set_at, &by, paired_ids);
        }
        WireMsg::Focus {
            route,
            target,
            arrival_side,
            offset,
            resistance_px,
            owner_dpi,
            reach,
        } => {
            if target == st.config.machine_id {
                let allowed = st
                    .config
                    .peers
                    .iter()
                    .find(|p| p.id == peer_id)
                    .is_some_and(|p| p.allow_drive)
                    && !st.config.paused
                    && st.driving_peer.is_none();

                let other_active = st.driven_by.as_ref().is_some_and(|(cur, _)| {
                    cur != peer_id && st.driven_last_input_at.elapsed() < Duration::from_secs(3)
                });

                if !allowed || other_active {
                    if let Some(in_l) = st.in_links.get(peer_id) {
                        let _ = in_l.tx.send(WireMsg::Refuse {
                            route,
                            reason: if !allowed {
                                "not_allowed".into()
                            } else {
                                "busy".into()
                            },
                        });
                    }
                    return;
                }

                if st
                    .driven_by
                    .as_ref()
                    .is_some_and(|(cur, _)| cur != peer_id)
                {
                    end_driven(st, driver, true);
                }

                let is_fresh_take = st
                    .driven_by
                    .as_ref()
                    .is_none_or(|(cur, _)| cur != peer_id);

                st.driven_by = Some((peer_id.to_string(), route));
                st.driven_last_input_at = Instant::now();
                st.driven_reach = reach;
                st.driven_resistance_px = resistance_px;
                st.driven_owner_dpi = if owner_dpi > 0 { owner_dpi } else { 96 };

                if let Some(in_l) = st.in_links.get(peer_id) {
                    let _ = in_l.tx.send(WireMsg::Accept { route });
                }

                if is_fresh_take {
                    st.driven_frac_x = 0.0;
                    st.driven_frac_y = 0.0;
                    if let Some(arr) = arrival_side {
                        let (lx, ly) = landing_position(monitors, arr, offset);
                        driver.set_cursor_pos(lx, ly);
                        if st.config.edge_glow {
                            let mon = active_edge_monitor(monitors, (lx, ly), arr);
                            st.glow = Some((arr, mon, 1.0, true, Instant::now()));
                        }
                    }
                    driven_edge.arm_arrival_grace(Instant::now());
                }
            } else if st
                .driven_by
                .as_ref()
                .is_some_and(|(cur, _)| cur == peer_id)
            {
                driver.release_all_injected();
                st.driven_by = None;
                st.driven_reach.clear();
                if st.config.clipboard_sync {
                    let tx_cb = ev_tx.clone();
                    clipboard_worker.capture_async(peer_id.to_string(), move |pid, payload| {
                        let _ = tx_cb.send(InternalEvent::ClipboardCaptured {
                            peer_id: pid,
                            payload,
                            via_inbound: true,
                        });
                    });
                }
            }
        }
        WireMsg::Clipboard {
            hash,
            text,
            image_zlib_b64,
            image_file_b64,
            width,
            height,
        } => {
            if st.driven_by.as_ref().is_some_and(|(cur, _)| cur == peer_id)
                && st.config.clipboard_sync
            {
                st.last_clipboard_hash_by_peer
                    .insert(peer_id.to_string(), hash);
                clipboard_worker.apply_async(ClipboardPayload {
                    hash,
                    text,
                    image_b64: image_zlib_b64,
                    image_file_b64,
                    width,
                    height,
                });
            }
        }
        WireMsg::AudioFrame {
            sample_rate,
            samples,
        } => {
            // Half-duplex + Virtual-Mic-Only routing prevents any bidirectional or speaker echo loop!
            if enable_live_io
                && st.config.allow_remote_mic
                && !st.config.paused
                && st.config.mic_share_mode == MicShareMode::Off
            {
                route_incoming_audio(
                    &st.config.mic_output_target,
                    sample_rate,
                    &samples,
                    mic_rx,
                    mic_rx_last_attempt,
                );
            }
        }
        WireMsg::SpeakerFrame {
            sample_rate,
            channels,
            samples,
            ..
        } => {
            if enable_live_io
                && st.config.allow_remote_speaker
                && !st.config.paused
                && st.config.speaker_share_mode == SpeakerShareMode::Off
                && st.config.speaker_receive_from_peer.as_deref() == Some(peer_id)
            {
                route_incoming_speaker(
                    &st.config.speaker_output_target,
                    st.config.speaker_rx_gain_pct,
                    sample_rate,
                    channels,
                    &samples,
                    speaker_rx,
                    speaker_rx_last_attempt,
                );
            }
        }
        WireMsg::SpeakerVolumeKey {
            vk,
            scan,
            extended,
            down,
        } => {
            // Only volume keys, and only from the peer whose sound this PC is playing.
            if enable_live_io
                && crate::key_router::is_volume_key(vk)
                && st.config.allow_remote_speaker
                && !st.config.paused
                && st.config.speaker_share_mode == SpeakerShareMode::Off
                && st.config.speaker_receive_from_peer.as_deref() == Some(peer_id)
            {
                driver.inject_key(vk, scan, extended, down);
            }
        }
        WireMsg::Key {
            seq,
            vk,
            scan,
            extended,
            down,
        } => {
            if st.driven_by.as_ref().is_some_and(|(cur, _)| cur == peer_id) {
                st.driven_last_input_at = Instant::now();
                driver.inject_key(vk, scan, extended, down);
                maybe_ack(st, peer_id, seq, highest_in_seq, last_ack_sent);
            }
        }
        WireMsg::MouseButton { seq, button, down } => {
            if st.driven_by.as_ref().is_some_and(|(cur, _)| cur == peer_id) {
                st.driven_last_input_at = Instant::now();
                driver.inject_mouse_button(button, down);
                if button == MouseBtn::Left {
                    if down {
                        st.driven_drag_paths.clear();
                        let dpos = driver.cursor_pos();
                        st.driven_press_pos = Some(dpos);
                        st.driven_press_probed = false;
                        if enable_live_io && st.config.edge_folder_drag {
                            let tx_cand = ev_tx.clone();
                            thread::spawn(move || {
                                thread::sleep(Duration::from_millis(32));
                                let paths =
                                    file_beam::query_dragged_explorer_paths_at(dpos.0, dpos.1);
                                if !paths.is_empty() {
                                    let _ =
                                        tx_cand.send(InternalEvent::DrivenDragCandidate(paths));
                                }
                            });
                        }
                    } else {
                        st.driven_press_pos = None;
                        st.driven_drag_paths.clear();
                    }
                }
                maybe_ack(st, peer_id, seq, highest_in_seq, last_ack_sent);
            }
        }
        WireMsg::MouseWheel {
            seq,
            horizontal,
            delta,
        } => {
            if st.driven_by.as_ref().is_some_and(|(cur, _)| cur == peer_id) {
                st.driven_last_input_at = Instant::now();
                driver.inject_mouse_wheel(horizontal, delta);
                maybe_ack(st, peer_id, seq, highest_in_seq, last_ack_sent);
            }
        }
        WireMsg::MouseMove { seq, dx, dy } => {
            if let Some((owner_id, route)) = st.driven_by.clone()
                && owner_id == peer_id
            {
                st.driven_last_input_at = Instant::now();
                // Compensate physical travel across mixed-DPI screens (e.g. 100% 1080p <-> 150%/200% 4K)
                let (adj_dx, adj_dy) = if st.config.dpi_aware_pointer && st.driven_owner_dpi > 0 {
                    let ratio =
                        (local_cursor_dpi as f32 / st.driven_owner_dpi as f32).clamp(0.5, 2.5);
                    if (ratio - 1.0).abs() < 0.02 {
                        (dx, dy)
                    } else {
                        let sx = dx as f32 * ratio + st.driven_frac_x;
                        let sy = dy as f32 * ratio + st.driven_frac_y;
                        let ix = sx.trunc() as i32;
                        let iy = sy.trunc() as i32;
                        st.driven_frac_x = sx - ix as f32;
                        st.driven_frac_y = sy - iy as f32;
                        (ix, iy)
                    }
                } else {
                    (dx, dy)
                };
                if adj_dx != 0 || adj_dy != 0 {
                    driver.inject_mouse_move(adj_dx, adj_dy);
                    if let Some((ghost, clear_at, last_probe)) = rx_live_drag.as_mut()
                        && clear_at.is_none()
                    {
                        let cur = driver.cursor_pos();
                        ghost.cursor_pos = cur;
                        if enable_live_io {
                            move_live_drag_ghost(
                                cur.0 + LIVE_GHOST_OFFSET_X,
                                cur.1 + LIVE_GHOST_OFFSET_Y,
                            );
                            if last_probe.elapsed() >= Duration::from_millis(180) {
                                *last_probe = Instant::now();
                                let fb = st.beam_dest_override.clone().unwrap_or_else(|| {
                                    config::resolve_beam_destination_dir(st.config.beam_dest)
                                });
                                let (_, lbl) = file_beam::resolve_drop_target_at(
                                    cur.0,
                                    cur.1,
                                    &fb,
                                    st.config.beam_dest.label(),
                                );
                                ghost.target_label = lbl;
                            }
                        }
                    }
                    check_driven_edge_crossing(
                        st,
                        &owner_id,
                        route,
                        adj_dx,
                        adj_dy,
                        driver,
                        monitors,
                        driven_edge,
                        ev_tx,
                        enable_live_io,
                    );
                }
                maybe_ack(st, peer_id, seq, highest_in_seq, last_ack_sent);
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn check_driven_edge_crossing(
    st: &mut SharedCore,
    owner_id: &str,
    route: u64,
    dx: i32,
    dy: i32,
    driver: &Arc<dyn InputDriver>,
    monitors: &[MonitorRect],
    driven_edge: &mut EdgeEngine,
    ev_tx: &Sender<InternalEvent>,
    enable_live_io: bool,
) {
    // Arm zones that lead back to `owner_id` OR onward to any peer in `owner`'s `reach` (3-PC chain!)
    let zones: Vec<EdgeZoneConfig> = st
        .config
        .peers
        .iter()
        .filter_map(|p| {
            let side = p.side?;
            if p.id == owner_id || st.driven_reach.contains(&p.id) {
                Some(EdgeZoneConfig {
                    peer_id: p.id.clone(),
                    side,
                    source_monitor: p.source_monitor,
                })
            } else {
                None
            }
        })
        .collect();
    driven_edge.set_zones(&zones, st.driven_resistance_px);

    let pos = driver.cursor_pos();
    if enable_live_io
        && st.config.edge_folder_drag
        && st.driven_drag_paths.is_empty()
        && !st.driven_press_probed
        && let Some((px, py)) = st.driven_press_pos
        && (pos.0 - px).abs() + (pos.1 - py).abs() >= 12
    {
        st.driven_press_probed = true;
        st.driven_drag_paths = file_beam::query_dragged_explorer_paths_at(px, py);
    }

    match driven_edge.feed(monitors, pos, dx, dy, false, Instant::now()) {
        EdgeOutcome::Hold {
            side,
            pressure,
            clamped_pos,
            ..
        } => {
            driver.set_cursor_pos(clamped_pos.0, clamped_pos.1);
            if st.config.edge_glow && pressure > 0.02 {
                let mon = active_edge_monitor(monitors, clamped_pos, side);
                st.glow = Some((side, mon, pressure, false, Instant::now()));
            }
        }
        EdgeOutcome::Cross {
            peer_id: next_peer,
            departure_side,
            arrival_side,
            offset,
        } => {
            if st.config.edge_glow {
                let mon = active_edge_monitor(monitors, pos, departure_side);
                st.glow = Some((departure_side, mon, 1.0, true, Instant::now()));
            }
            let dragged_back = if st.config.edge_folder_drag && !st.driven_drag_paths.is_empty() {
                st.driven_press_pos = None;
                if enable_live_io {
                    driver.inject_key(0x1B, 0x01, false, true);
                    driver.inject_key(0x1B, 0x01, false, false);
                    driver.inject_mouse_button(MouseBtn::Left, false);
                }
                Some(std::mem::take(&mut st.driven_drag_paths))
            } else {
                None
            };
            driven_edge.arm_arrival_grace(Instant::now());
            if let Some(in_l) = st.in_links.get(owner_id) {
                let _ = in_l.tx.send(WireMsg::Switch {
                    route,
                    next: next_peer.clone(),
                    arrival_side: Some(arrival_side),
                    offset,
                });
            }
            if let Some(paths) = dragged_back
                && let Some(out_l) = st.out_links.get(&next_peer)
            {
                let out_tx = out_l.tx.clone();
                let caps = out_l.peer_caps;
                let pname = st
                    .config
                    .peers
                    .iter()
                    .find(|p| p.id == next_peer)
                    .map(|p| p.display_name().to_string())
                    .unwrap_or_else(|| "Connected Laptop".into());
                let my_name = st.config.machine_name.clone();
                let tid = (monotonic_ms() << 10) ^ st.route_counter.wrapping_add(77);
                let peer_v050 = (caps & PROTO_CAPS_V050) != 0;
                st.log(format!(
                    "Live cross-screen drag -> {pname} ({} item{})",
                    paths.len(),
                    if paths.len() == 1 { "" } else { "s" }
                ));
                spawn_beam_sender(
                    tid,
                    pname,
                    my_name,
                    paths,
                    false,
                    peer_v050,
                    false,
                    Arc::new(AtomicBool::new(false)),
                    out_tx,
                    ev_tx.clone(),
                );
            }
        }
        EdgeOutcome::Pass { .. } => {}
    }
}

fn maybe_ack(
    st: &SharedCore,
    peer_id: &str,
    seq: u64,
    highest: &mut u64,
    last_sent: &mut Instant,
) {
    if seq > *highest {
        *highest = seq;
    }
    if last_sent.elapsed() >= Duration::from_millis(15) {
        if let Some(in_l) = st.in_links.get(peer_id) {
            let _ = in_l.tx.send(WireMsg::Ack {
                seq: *highest,
                held_us: 0,
            });
        }
        *last_sent = Instant::now();
    }
}

fn send_wol(mac: &str) -> bool {
    let bytes: Vec<u8> = mac
        .split([':', '-'])
        .filter_map(|part| u8::from_str_radix(part.trim(), 16).ok())
        .collect();
    if bytes.len() != 6 {
        return false;
    }
    let mut pkt = Vec::with_capacity(102);
    pkt.extend_from_slice(&[0xFF; 6]);
    for _ in 0..16 {
        pkt.extend_from_slice(&bytes);
    }
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
        return false;
    };
    let _ = sock.set_broadcast(true);
    sock.send_to(&pkt, "255.255.255.255:9").is_ok()
}

// =========================================================================
// End-to-End 3-Laptop Loopback Integration Test (`Left <-> Center <-> Right`)
// =========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win_input::VirtualDriver;

    #[test]
    fn a_paired_laptop_cannot_turn_on_this_laptops_mic_without_permission() {
        let tmp =
            std::env::temp_dir().join(format!("winglide-privacy-{}", crypto::generate_pair_id()));
        std::fs::create_dir_all(&tmp).unwrap();
        // Default settings: a peer may not turn this laptop's mic on.
        let (a, _a_cap, _a_drv) = spawn_sim_laptop("Laptop-SCAR16", tmp.join("a.json"));
        let (b, _b_cap, _b_drv) = spawn_sim_laptop("Laptop-PREDAT", tmp.join("b.json"));
        let a_id = a.snapshot.read().unwrap().config.machine_id.clone();
        pair_two(&b, &a);
        pair_two(&a, &b);

        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let refused = {
                let _ = b.cmd_tx.send(MeshCommand::RequestRemoteMic {
                    peer_id: a_id.clone(),
                    mode: MicShareMode::AlwaysStream,
                });
                thread::sleep(Duration::from_millis(60));
                a.snapshot.read().unwrap().logs.iter().any(|l| {
                    l.contains("Refused a paired laptop's request to turn on this laptop's microphone")
                })
            };
            if refused {
                break;
            }
            assert!(Instant::now() < deadline, "the mic request was never refused");
        }
        assert_eq!(
            a.snapshot.read().unwrap().config.mic_share_mode,
            MicShareMode::Off,
            "the refused request must not switch the mic on"
        );

        let _ = a.cmd_tx.send(MeshCommand::Shutdown);
        let _ = b.cmd_tx.send(MeshCommand::Shutdown);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn spawn_sim_laptop(name: &str, temp_file: PathBuf) -> (MeshHandle, Sender<CapturedEvent>, Arc<VirtualDriver>) {
        spawn_sim_laptop_with(name, temp_file, |_| {})
    }

    fn spawn_sim_laptop_with(
        name: &str,
        temp_file: PathBuf,
        tweak: impl FnOnce(&mut AppConfig),
    ) -> (MeshHandle, Sender<CapturedEvent>, Arc<VirtualDriver>) {
        let mons = vec![MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }];
        let drv = Arc::new(VirtualDriver::new(mons, (960, 540)));
        let (cap_tx, cap_rx) = mpsc::channel();
        let ctl = Arc::new(CaptureControl::default());
        let mut cfg = AppConfig {
            machine_id: crypto::generate_machine_id(),
            machine_name: name.into(),
            listen_port: 0, // OS-assigned loopback port
            resistance_px: 40,
            clipboard_sync: false, // Never touch OS clipboard in parallel unit tests
            ..AppConfig::default()
        };
        tweak(&mut cfg);
        let handle = start_mesh(cfg, temp_file, drv.clone(), cap_rx, ctl, false).expect("start mesh");
        (handle, cap_tx, drv)
    }

    fn pair_two(host: &MeshHandle, joiner: &MeshHandle) {
        host.cmd_tx.send(MeshCommand::StartPairHost).unwrap();
        let (port, pin) = loop {
            let s = host.snapshot.read().unwrap();
            if let Some(code) = &s.active_pair_code {
                break (s.bound_port, code.pin.clone());
            }
            drop(s);
            thread::sleep(Duration::from_millis(15));
        };
        joiner
            .cmd_tx
            .send(MeshCommand::JoinPair {
                host: "127.0.0.1".into(),
                port,
                pin,
            })
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(6);
        let host_id = host.snapshot.read().unwrap().config.machine_id.clone();
        loop {
            let ready = joiner
                .snapshot
                .read()
                .unwrap()
                .peer_status
                .get(&host_id)
                .is_some_and(|st| st.connected_out && st.accepts_input);
            if ready {
                break;
            }
            assert!(Instant::now() < deadline, "Timed out waiting for paired link");
            thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn three_windows_laptops_pair_and_chain_left_to_center_to_right_and_back() {
        let tmp = std::env::temp_dir().join(format!("winglide-test-{}", crypto::generate_pair_id()));
        let _ = std::fs::create_dir_all(&tmp);

        let (left, left_cap, left_drv) = spawn_sim_laptop("Laptop-Left", tmp.join("left.json"));
        let (center, _center_cap, _center_drv) = spawn_sim_laptop("Laptop-Center", tmp.join("center.json"));
        let (right, _right_cap, right_drv) = spawn_sim_laptop("Laptop-Right", tmp.join("right.json"));

        let left_id = left.snapshot.read().unwrap().config.machine_id.clone();
        let center_id = center.snapshot.read().unwrap().config.machine_id.clone();
        let right_id = right.snapshot.read().unwrap().config.machine_id.clone();

        // Full 3-laptop mesh pairing: Left <-> Center, Center <-> Right, Left <-> Right
        pair_two(&center, &left);
        pair_two(&right, &center);
        pair_two(&right, &left);

        // Configure desk arrangement: [ Left ] <-> [ Center ] <-> [ Right ]
        left.cmd_tx
            .send(MeshCommand::AssignSide {
                peer_id: center_id.clone(),
                side: Some(Side::Right),
            })
            .unwrap();
        center
            .cmd_tx
            .send(MeshCommand::AssignSide {
                peer_id: left_id.clone(),
                side: Some(Side::Left),
            })
            .unwrap();
        center
            .cmd_tx
            .send(MeshCommand::AssignSide {
                peer_id: right_id.clone(),
                side: Some(Side::Right),
            })
            .unwrap();
        right
            .cmd_tx
            .send(MeshCommand::AssignSide {
                peer_id: center_id.clone(),
                side: Some(Side::Left),
            })
            .unwrap();

        // Wait for bidirectional links to settle
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let c_has_r = center
                .snapshot
                .read()
                .unwrap()
                .peer_status
                .get(&right_id)
                .is_some_and(|s| s.connected_out);
            let l_has_r = left
                .snapshot
                .read()
                .unwrap()
                .peer_status
                .get(&right_id)
                .is_some_and(|s| s.connected_out && s.accepts_input);
            if c_has_r && l_has_r {
                break;
            }
            assert!(Instant::now() < deadline, "Mesh links did not settle");
            thread::sleep(Duration::from_millis(25));
        }
        thread::sleep(Duration::from_millis(80));

        // 1. Place Laptop-Left's cursor at its right outer edge and push right -> crosses to Laptop-Center!
        left_drv.set_cursor_pos(1919, 540);
        left_cap.send(CapturedEvent::RawDelta { dx: 60, dy: 0 }).unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if left.snapshot.read().unwrap().driving_peer.as_deref() == Some(center_id.as_str()) {
                break;
            }
            assert!(Instant::now() < deadline, "Left did not cross to Center");
            thread::sleep(Duration::from_millis(15));
        }

        // Wait past arrival grace (320 ms), sweep across Laptop-Center to its right edge, and push through -> hops to Laptop-Right!
        thread::sleep(Duration::from_millis(330));
        for _ in 0..20 {
            left_cap.send(CapturedEvent::RawDelta { dx: 110, dy: 0 }).unwrap();
            thread::sleep(Duration::from_millis(8));
        }

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if left.snapshot.read().unwrap().driving_peer.as_deref() == Some(right_id.as_str()) {
                break;
            }
            assert!(Instant::now() < deadline, "Did not chain from Center onto Right");
            thread::sleep(Duration::from_millis(15));
        }

        // 2. Type 'A' (VK 0x41) on Laptop-Left's keyboard -> verify Laptop-Right receives it!
        left_cap
            .send(CapturedEvent::Key {
                vk: 0x41,
                scan: 0x1E,
                extended: false,
                down: true,
            })
            .unwrap();
        left_cap
            .send(CapturedEvent::Key {
                vk: 0x41,
                scan: 0x1E,
                extended: false,
                down: false,
            })
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if right_drv.recorded_keys().contains(&(0x41, true)) {
                break;
            }
            assert!(Instant::now() < deadline, "Keystroke did not arrive on Laptop-Right");
            thread::sleep(Duration::from_millis(15));
        }

        // 3. Bring input home cleanly and shut down all 3 simulated laptops
        left.cmd_tx.send(MeshCommand::BringInputHome).unwrap();
        thread::sleep(Duration::from_millis(60));
        assert!(left.snapshot.read().unwrap().driving_peer.is_none());

        let _ = left.cmd_tx.send(MeshCommand::Shutdown);
        let _ = center.cmd_tx.send(MeshCommand::Shutdown);
        let _ = right.cmd_tx.send(MeshCommand::Shutdown);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dual_monitor_center_pc_crosses_internal_seam_locally_and_chains_both_outer_edges() {
        let tmp = std::env::temp_dir().join(format!("winglide-mm-{}", crypto::generate_pair_id()));
        let _ = std::fs::create_dir_all(&tmp);

        let (left, left_cap, left_drv) = spawn_sim_laptop("Laptop-Left", tmp.join("left.json"));
        let (right, _right_cap, _right_drv) = spawn_sim_laptop("Laptop-Right", tmp.join("right.json"));

        // Center PC has TWO monitors side-by-side: Display 1 (0..1920x1080) + Display 2 (1920..4480x1440)
        let center_mons = vec![
            MonitorRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            MonitorRect {
                x: 1920,
                y: -180,
                width: 2560,
                height: 1440,
            },
        ];
        let center_drv = Arc::new(VirtualDriver::new(center_mons, (960, 540)));
        let (_center_cap, center_rx) = mpsc::channel();
        let center = start_mesh(
            AppConfig {
                machine_id: crypto::generate_machine_id(),
                machine_name: "Center-DualMonitor-PC".into(),
                listen_port: 0,
                resistance_px: 40,
                clipboard_sync: false,
                ..AppConfig::default()
            },
            tmp.join("center.json"),
            center_drv.clone(),
            center_rx,
            Arc::new(CaptureControl::default()),
            false,
        )
        .expect("start dual-monitor center mesh");

        let left_id = left.snapshot.read().unwrap().config.machine_id.clone();
        let center_id = center.snapshot.read().unwrap().config.machine_id.clone();
        let right_id = right.snapshot.read().unwrap().config.machine_id.clone();

        pair_two(&center, &left);
        pair_two(&right, &center);
        pair_two(&right, &left);

        left.cmd_tx
            .send(MeshCommand::AssignSide {
                peer_id: center_id.clone(),
                side: Some(Side::Right),
            })
            .unwrap();
        center
            .cmd_tx
            .send(MeshCommand::AssignSide {
                peer_id: left_id.clone(),
                side: Some(Side::Left),
            })
            .unwrap();
        center
            .cmd_tx
            .send(MeshCommand::AssignSide {
                peer_id: right_id.clone(),
                side: Some(Side::Right),
            })
            .unwrap();
        right
            .cmd_tx
            .send(MeshCommand::AssignSide {
                peer_id: center_id.clone(),
                side: Some(Side::Left),
            })
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let ok = center
                .snapshot
                .read()
                .unwrap()
                .peer_status
                .get(&right_id)
                .is_some_and(|s| s.connected_out)
                && left
                    .snapshot
                    .read()
                    .unwrap()
                    .peer_status
                    .get(&right_id)
                    .is_some_and(|s| s.connected_out && s.accepts_input);
            if ok {
                break;
            }
            assert!(Instant::now() < deadline, "Multi-monitor mesh links timed out");
            thread::sleep(Duration::from_millis(25));
        }
        thread::sleep(Duration::from_millis(80));

        // Step 1: Cross from Laptop-Left onto Center PC's Display 1 (lands near x = 1)
        left_drv.set_cursor_pos(1919, 540);
        left_cap.send(CapturedEvent::RawDelta { dx: 60, dy: 0 }).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if left.snapshot.read().unwrap().driving_peer.as_deref() == Some(center_id.as_str()) {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(15));
        }

        // Step 2: Move 2,400 px right across Center PC's INTERNAL seam (Display 1 1919 -> Display 2 1920..2400).
        // Must cross smoothly onto Center PC's Display 2 WITHOUT prematurely jumping to Laptop-Right!
        thread::sleep(Duration::from_millis(330));
        for _ in 0..24 {
            left_cap.send(CapturedEvent::RawDelta { dx: 100, dy: 0 }).unwrap();
            thread::sleep(Duration::from_millis(6));
        }
        thread::sleep(Duration::from_millis(60));
        assert_eq!(
            left.snapshot.read().unwrap().driving_peer.as_deref(),
            Some(center_id.as_str()),
            "Internal seam between Display 1 and Display 2 must stay on Center PC!"
        );
        let c_pos = center_drv.cursor_pos();
        assert!(
            c_pos.0 >= 1920 && c_pos.0 < 4479,
            "Expected cursor on Center Display 2, got {c_pos:?}"
        );

        // Step 3: Continue another 2,200 px right past Center Display 2's outer wall (x = 4479) -> chains to Laptop-Right!
        for _ in 0..22 {
            left_cap.send(CapturedEvent::RawDelta { dx: 105, dy: 0 }).unwrap();
            thread::sleep(Duration::from_millis(6));
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if left.snapshot.read().unwrap().driving_peer.as_deref() == Some(right_id.as_str()) {
                break;
            }
            assert!(Instant::now() < deadline, "Did not cross outer wall of Display 2 to Laptop-Right");
            thread::sleep(Duration::from_millis(15));
        }

        // Step 4: Sweep left across Laptop-Right back to x=0 and push through -> lands on Center Display 2's outer right wall (x = 4478)!
        thread::sleep(Duration::from_millis(330));
        for _ in 0..10 {
            left_cap.send(CapturedEvent::RawDelta { dx: -80, dy: 0 }).unwrap();
            thread::sleep(Duration::from_millis(25));
            if left.snapshot.read().unwrap().driving_peer.as_deref() == Some(center_id.as_str()) {
                break;
            }
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if left.snapshot.read().unwrap().driving_peer.as_deref() == Some(center_id.as_str()) {
                break;
            }
            assert!(Instant::now() < deadline, "Did not return from Laptop-Right to Center Display 2");
            thread::sleep(Duration::from_millis(15));
        }
        assert!(
            center_drv.cursor_pos().0 >= 4350,
            "Expected arrival on Display 2 outer right wall, got {:?}",
            center_drv.cursor_pos()
        );

        let _ = left.cmd_tx.send(MeshCommand::Shutdown);
        let _ = center.cmd_tx.send(MeshCommand::Shutdown);
        let _ = right.cmd_tx.send(MeshCommand::Shutdown);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn auto_direct_udp_fastlane_upgrades_paired_laptops_and_streams_mouse_sub_ms() {
        let tmp = std::env::temp_dir().join(format!("winglide-fast-{}", crypto::generate_pair_id()));
        let _ = std::fs::create_dir_all(&tmp);

        let (a, a_cap, a_drv) = spawn_sim_laptop("Laptop-A", tmp.join("a.json"));
        let (b, _b_cap, b_drv) = spawn_sim_laptop("Laptop-B", tmp.join("b.json"));
        let b_id = b.snapshot.read().unwrap().config.machine_id.clone();

        pair_two(&b, &a);
        a.cmd_tx
            .send(MeshCommand::AssignSide {
                peer_id: b_id.clone(),
                side: Some(Side::Right),
            })
            .unwrap();

        // Wait for automatic DirectLinkOffer + FastProbe/FastPong upgrade to `Direct UDP · AC_VO`!
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let badge = a
                .snapshot
                .read()
                .unwrap()
                .peer_status
                .get(&b_id)
                .map(|s| s.transport_badge.clone())
                .unwrap_or_default();
            if badge == DirectPathKind::UdpLanVo.badge_label() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Expected automatic upgrade to Direct UDP · AC_VO, got '{badge}'"
            );
            thread::sleep(Duration::from_millis(25));
        }

        // Cross onto Laptop-B and stream mouse movement over encrypted UDP fast-lane!
        let start_b = b_drv.cursor_pos();
        a_drv.set_cursor_pos(1919, 540);
        a_cap.send(CapturedEvent::RawDelta { dx: 60, dy: 0 }).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if a.snapshot.read().unwrap().driving_peer.as_deref() == Some(b_id.as_str()) {
                break;
            }
            assert!(Instant::now() < deadline, "Did not cross to Laptop-B");
            thread::sleep(Duration::from_millis(15));
        }

        let landed_b = b_drv.cursor_pos();
        a_cap.send(CapturedEvent::RawDelta { dx: 140, dy: 35 }).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let cur = b_drv.cursor_pos();
            if cur.0 >= landed_b.0 + 120 && cur.1 >= landed_b.1 + 25 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Encrypted UDP fast-lane MouseMove did not move Laptop-B cursor (was {start_b:?} -> {landed_b:?} -> {cur:?})"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let _ = a.cmd_tx.send(MeshCommand::Shutdown);
        let _ = b.cmd_tx.send(MeshCommand::Shutdown);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn seamless_folder_beam_streams_nested_directory_across_paired_laptops() {
        let tmp = std::env::temp_dir().join(format!("winglide-fbeam-{}", crypto::generate_pair_id()));
        let src_dir = tmp.join("src").join("Client-Deliverables");
        let dst_dir = tmp.join("b-desktop");
        std::fs::create_dir_all(src_dir.join("contracts")).unwrap();
        std::fs::write(src_dir.join("overview.md"), b"# Q4 Plan\nShipped!").unwrap();
        std::fs::write(src_dir.join("contracts").join("spec.bin"), vec![0x7Au8; 150_000]).unwrap();

        let (a, _a_cap, _a_drv) = spawn_sim_laptop("Laptop-A", tmp.join("a.json"));
        let (b, _b_cap, _b_drv) = spawn_sim_laptop("Laptop-B", tmp.join("b.json"));
        let a_id = a.snapshot.read().unwrap().config.machine_id.clone();
        let b_id = b.snapshot.read().unwrap().config.machine_id.clone();

        pair_two(&b, &a);
        pair_two(&a, &b);
        b.cmd_tx
            .send(MeshCommand::SetBeamDestOverride(Some(dst_dir.clone())))
            .unwrap();

        // Wait until bidirectional links (`a -> b` and `b -> a`) are active
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let ab = a
                .snapshot
                .read()
                .unwrap()
                .peer_status
                .get(&b_id)
                .is_some_and(|s| s.connected_out);
            let ba = b
                .snapshot
                .read()
                .unwrap()
                .peer_status
                .get(&a_id)
                .is_some_and(|s| s.connected_in || s.connected_out);
            if ab && ba {
                break;
            }
            assert!(Instant::now() < deadline, "Links did not come up for folder beam");
            thread::sleep(Duration::from_millis(20));
        }

        // Drop `Client-Deliverables` folder on Laptop-A targeting Laptop-B!
        a.cmd_tx
            .send(MeshCommand::BeamPaths {
                peer_id: b_id.clone(),
                paths: vec![src_dir.clone()],
                is_clipboard: false,
            })
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let got = b
                .snapshot
                .read()
                .unwrap()
                .recent_transfers
                .front()
                .cloned();
            if let Some(rx) = got {
                assert_eq!(rx.title, "Client-Deliverables");
                assert_eq!(rx.file_count, 2);
                assert!(rx.is_folder);
                assert_eq!(
                    std::fs::read(dst_dir.join("Client-Deliverables").join("overview.md")).unwrap(),
                    b"# Q4 Plan\nShipped!"
                );
                assert_eq!(
                    std::fs::read(
                        dst_dir
                            .join("Client-Deliverables")
                            .join("contracts")
                            .join("spec.bin")
                    )
                    .unwrap()
                    .len(),
                    150_000
                );
                break;
            }
            assert!(Instant::now() < deadline, "Folder beam did not complete on Laptop-B");
            thread::sleep(Duration::from_millis(25));
        }

        let _ = a.cmd_tx.send(MeshCommand::Shutdown);
        let _ = b.cmd_tx.send(MeshCommand::Shutdown);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn live_cross_screen_drag_ghost_and_remote_mic_pull_work_end_to_end() {
        let tmp =
            std::env::temp_dir().join(format!("winglide-v050-{}", crypto::generate_pair_id()));
        let src_dir = tmp.join("src").join("Live-Dragged-Folder");
        let dst_dir = tmp.join("b-drop-target");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();
        std::fs::write(src_dir.join("hello.txt"), b"smooth 120hz cross-screen drag").unwrap();

        // Laptop-SCAR16 lets paired laptops turn its mic on (see the refusal test below otherwise).
        let (a, a_cap, _a_drv) = spawn_sim_laptop_with("Laptop-SCAR16", tmp.join("a.json"), |c| {
            c.allow_peer_start_mic = Some(true)
        });
        let (b, _b_cap, b_drv) = spawn_sim_laptop("Laptop-GALAXY", tmp.join("b.json"));
        let a_id = a.snapshot.read().unwrap().config.machine_id.clone();
        let b_id = b.snapshot.read().unwrap().config.machine_id.clone();

        pair_two(&b, &a);
        pair_two(&a, &b);
        b.cmd_tx
            .send(MeshCommand::SetBeamDestOverride(Some(dst_dir.clone())))
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let caps = a
                .snapshot
                .read()
                .unwrap()
                .peer_status
                .get(&b_id)
                .map(|s| s.proto_caps)
                .unwrap_or(0);
            let ba = b
                .snapshot
                .read()
                .unwrap()
                .peer_status
                .get(&a_id)
                .is_some_and(|s| s.connected_in || s.connected_out);
            if (caps & PROTO_CAPS_V050) != 0 && ba {
                break;
            }
            assert!(Instant::now() < deadline, "v0.5.0 capability handshake timed out");
            thread::sleep(Duration::from_millis(20));
        }

        // 1. Verify 1-click Remote Mic Pull (`Use Laptop-SCAR16's Mic Here`) updates Laptop-SCAR16's config!
        b.cmd_tx
            .send(MeshCommand::RequestRemoteMic {
                peer_id: a_id.clone(),
                mode: MicShareMode::AlwaysStream,
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if a.snapshot.read().unwrap().config.mic_share_mode == MicShareMode::AlwaysStream {
                break;
            }
            assert!(Instant::now() < deadline, "Remote mic pull did not update sender mic_share_mode");
            thread::sleep(Duration::from_millis(20));
        }

        // 2. Start Live Cross-Screen Drag from Laptop-SCAR16 -> Laptop-GALAXY!
        a.cmd_tx
            .send(MeshCommand::StartLiveDragTo {
                peer_id: b_id.clone(),
                paths: vec![src_dir.clone()],
            })
            .unwrap();

        // Verify floating `LiveDragGhost` appears on Laptop-GALAXY AND folder is NOT committed before mouse release!
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(ghost) = b.snapshot.read().unwrap().live_drag_ghost.clone() {
                assert_eq!(ghost.title, "Live-Dragged-Folder");
                assert!(ghost.is_folder);
                break;
            }
            assert!(Instant::now() < deadline, "LiveDragGhost did not appear on Laptop-GALAXY");
            thread::sleep(Duration::from_millis(20));
        }
        a_cap.send(CapturedEvent::RawDelta { dx: 240, dy: 90 }).unwrap();
        thread::sleep(Duration::from_millis(120));
        assert!(
            b_drv.cursor_pos().0 >= 200,
            "Cursor did not glide across Laptop-GALAXY during live drag"
        );
        assert!(
            !dst_dir.join("Live-Dragged-Folder").exists(),
            "Live drag must hold in staging until mouse button is released!"
        );

        // 3. Release Left Mouse Button -> commits `Live-Dragged-Folder` immediately at drop target!
        a_cap
            .send(CapturedEvent::MouseButton {
                button: MouseBtn::Left,
                down: false,
            })
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if dst_dir.join("Live-Dragged-Folder").join("hello.txt").exists() {
                assert_eq!(
                    std::fs::read(dst_dir.join("Live-Dragged-Folder").join("hello.txt")).unwrap(),
                    b"smooth 120hz cross-screen drag"
                );
                break;
            }
            assert!(Instant::now() < deadline, "LiveDragDrop did not commit folder on release");
            thread::sleep(Duration::from_millis(20));
        }

        let _ = a.cmd_tx.send(MeshCommand::Shutdown);
        let _ = b.cmd_tx.send(MeshCommand::Shutdown);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn anti_echo_guard_blocks_open_mic_to_legacy_peer_without_virtual_cable() {
        let mut diags = BTreeMap::new();
        // 1. Legacy v0.5.0 peer (`caps = PROTO_CAPS_V050`) with `virtual_mic_name = None` MUST be blocked!
        diags.insert(
            "peer-galaxy".to_string(),
            PeerDiagReport {
                version: "0.5.0".into(),
                machine_name: "AMRITPAL-GALAXY".into(),
                virtual_mic_name: None,
                ..Default::default()
            },
        );
        assert!(
            !peer_safe_from_speaker_echo("peer-galaxy", PROTO_CAPS_V050, &diags),
            "Must block mic streaming to v0.5.0 peer without Virtual Mic to prevent speaker echo!"
        );

        // 2. Once `AMRITPAL-GALAXY` installs `WinGlide Mic` OR upgrades to `v0.5.1+` (`PROTO_CAPS_NO_SPEAKER_ECHO`), allowed!
        assert!(peer_safe_from_speaker_echo(
            "peer-galaxy",
            PROTO_CAPS_V050 | PROTO_CAPS_NO_SPEAKER_ECHO,
            &diags
        ));
        diags.get_mut("peer-galaxy").unwrap().virtual_mic_name =
            Some("WinGlide Mic (AMRITPAL-SCAR16)".into());
        assert!(peer_safe_from_speaker_echo(
            "peer-galaxy",
            PROTO_CAPS_V050,
            &diags
        ));
    }

    #[test]
    fn speaker_sharing_survives_stale_update_config_and_unmute_notifies_peer() {
        let tmp =
            std::env::temp_dir().join(format!("winglide-spk-fix-{}", crypto::generate_pair_id()));
        std::fs::create_dir_all(&tmp).unwrap();

        let (predat, _p_cap, _p_drv) = spawn_sim_laptop("AMRITPAL-PREDAT", tmp.join("predat.json"));
        let (scar16, _s_cap, _s_drv) = spawn_sim_laptop("AMRITPAL-SCAR16", tmp.join("scar16.json"));
        let predat_id = predat.snapshot.read().unwrap().config.machine_id.clone();
        let scar16_id = scar16.snapshot.read().unwrap().config.machine_id.clone();

        pair_two(&scar16, &predat);
        pair_two(&predat, &scar16);

        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let p_caps = predat
                .snapshot
                .read()
                .unwrap()
                .peer_status
                .get(&scar16_id)
                .map(|s| s.proto_caps)
                .unwrap_or(0);
            let s_up = scar16
                .snapshot
                .read()
                .unwrap()
                .peer_status
                .get(&predat_id)
                .is_some_and(|s| s.connected_in && s.connected_out);
            if (p_caps & PROTO_CAPS_V010_SPEAKER) != 0 && s_up {
                break;
            }
            assert!(Instant::now() < deadline, "peers never linked with speaker caps");
            thread::sleep(Duration::from_millis(20));
        }

        // Capture a stale UI config snapshot BEFORE speaker sharing is turned on
        // (exactly what GPUI `update_cfg` holds right after a remote or local toggle).
        let mut stale_predat_cfg = predat.snapshot.read().unwrap().config.clone();
        assert_eq!(stale_predat_cfg.speaker_share_mode, SpeakerShareMode::Off);

        // 1. SCAR16 clicks "Play AMRITPAL-PREDAT Here" -> PREDAT switches to StreamToPeer.
        scar16
            .cmd_tx
            .send(MeshCommand::ShareLocalSpeaker {
                peer_id: predat_id.clone(),
                enable: true,
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if predat.snapshot.read().unwrap().config.speaker_share_mode
                == SpeakerShareMode::StreamToPeer
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "PREDAT did not switch to StreamToPeer when SCAR16 shared its speaker"
            );
            thread::sleep(Duration::from_millis(20));
        }

        // 2. PREDAT changes an unrelated setting via `UpdateConfig` carrying the stale snapshot
        //    (`speaker_share_mode == Off`): speaker sharing MUST NOT shift back to PREDAT's own speaker!
        stale_predat_cfg.pointer_speed = 1.5;
        predat
            .cmd_tx
            .send(MeshCommand::UpdateConfig(stale_predat_cfg))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if (predat.snapshot.read().unwrap().config.pointer_speed - 1.5).abs() < 0.01 {
                break;
            }
            assert!(Instant::now() < deadline, "UpdateConfig never applied");
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            predat.snapshot.read().unwrap().config.speaker_share_mode,
            SpeakerShareMode::StreamToPeer,
            "stale UpdateConfig must NOT clobber active speaker_share_mode back to Off!"
        );

        // 3. PREDAT runs `unmute_speaker`: BOTH PREDAT (Off) and SCAR16 (receive_from = None)
        //    must clear cleanly with zero split-brain!
        predat
            .cmd_tx
            .send(MeshCommand::RunLocalAudioAction("unmute_speaker".into()))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let p_off = predat.snapshot.read().unwrap().config.speaker_share_mode
                == SpeakerShareMode::Off;
            let s_off = scar16
                .snapshot
                .read()
                .unwrap()
                .config
                .speaker_receive_from_peer
                .is_none();
            if p_off && s_off {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "unmute_speaker left split-brain: predat_off={p_off} scar16_rx_cleared={s_off}"
            );
            thread::sleep(Duration::from_millis(20));
        }

        let _ = predat.cmd_tx.send(MeshCommand::Shutdown);
        let _ = scar16.cmd_tx.send(MeshCommand::Shutdown);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn speaker_tx_reconnect_grace_holds_across_brief_link_blip_but_stops_on_off_or_timeout() {
        let t0 = Instant::now();
        // Active link -> always keep
        assert!(should_keep_speaker_tx(
            SpeakerShareMode::StreamToPeer,
            false,
            true,
            None,
            t0
        ));
        // Momentary 1.5 s link migration blip -> keep streaming/muted so sound never jumps back locally
        assert!(should_keep_speaker_tx(
            SpeakerShareMode::StreamToPeer,
            false,
            false,
            Some(t0),
            t0 + Duration::from_millis(1500)
        ));
        // Offline > 4 s -> drop cleanly so local speaker unmutes
        assert!(!should_keep_speaker_tx(
            SpeakerShareMode::StreamToPeer,
            false,
            false,
            Some(t0),
            t0 + Duration::from_secs(5)
        ));
        // Explicit Off or Paused -> drop immediately regardless of grace
        assert!(!should_keep_speaker_tx(
            SpeakerShareMode::Off,
            false,
            true,
            Some(t0),
            t0 + Duration::from_millis(100)
        ));
        assert!(!should_keep_speaker_tx(
            SpeakerShareMode::StreamToPeer,
            true,
            true,
            Some(t0),
            t0 + Duration::from_millis(100)
        ));
    }
}
