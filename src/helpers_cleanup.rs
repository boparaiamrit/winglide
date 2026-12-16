//! Clean, single-UAC detection and uninstallation of every Windows helper WinGlide can install:
//!
//! 1. **Admin Input Helper** (`WinGlideInput` LocalSystem service + `%ProgramFiles%\WinGlide`)
//! 2. **Virtual Microphone** (`VB-Audio Virtual Cable` kernel driver — strictly `ROOT\MEDIA\*`
//!    and `Provider Name: VB-Audio` only; never touches Realtek, Poly Sync, PD200X, Lenovo,
//!    Razer, Bluetooth, or any physical audio device)
//! 3. **Virtual Webcam** (`C:\ProgramData\WinGlide\winglide_vcam.dll` COM CLSID + shared memory)
//! 4. **Windows Firewall Rules** (`WinGlide`, `WinGlide App`, `WinGlide LAN`,
//!    `WinGlide Direct UDP & Discovery`)
//!
//! Designed so the user can uninstall any individual helper OR click **Uninstall All Helpers**
//! directly inside the WinGlide GUI with one Windows admin prompt, graceful pre-cleanup of active
//! audio/camera handles, and a full timestamped log at `%LOCALAPPDATA%\winglide\helper-uninstall.log`.

use crate::audio_bridge::AudioInventory;
use crate::mesh::MeshCommand;
use crate::secure_input::HelperStatus;
use crate::ui::Tone;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Managed Windows Firewall rule display names created by WinGlide / its installer.
pub const MANAGED_FIREWALL_RULES: &[&str] = &[
    "WinGlide",
    "WinGlide App",
    "WinGlide LAN",
    "WinGlide Direct UDP & Discovery",
    "WinGlide \u{2014} Multi-Laptop Windows Keyboard & Mouse Bridge",
    "WinGlide \u{00e2}\u{20ac}\u{201d} Multi-Laptop Windows Keyboard & Mouse Bridge",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HelperScope {
    pub input_helper: bool,
    pub virtual_mic: bool,
    pub virtual_cam: bool,
    pub firewall_rules: bool,
}

impl HelperScope {
    pub const fn all() -> Self {
        Self {
            input_helper: true,
            virtual_mic: true,
            virtual_cam: true,
            firewall_rules: true,
        }
    }

    pub const fn input_helper() -> Self {
        Self {
            input_helper: true,
            virtual_mic: false,
            virtual_cam: false,
            firewall_rules: false,
        }
    }

    pub const fn virtual_mic() -> Self {
        Self {
            input_helper: false,
            virtual_mic: true,
            virtual_cam: false,
            firewall_rules: false,
        }
    }

    pub const fn virtual_cam() -> Self {
        Self {
            input_helper: false,
            virtual_mic: false,
            virtual_cam: true,
            firewall_rules: false,
        }
    }

    pub const fn firewall_rules() -> Self {
        Self {
            input_helper: false,
            virtual_mic: false,
            virtual_cam: false,
            firewall_rules: true,
        }
    }

    pub const fn is_empty(self) -> bool {
        !self.input_helper && !self.virtual_mic && !self.virtual_cam && !self.firewall_rules
    }

    pub const fn is_all(self) -> bool {
        self.input_helper && self.virtual_mic && self.virtual_cam && self.firewall_rules
    }

    pub fn to_cli_arg(self) -> String {
        if self.is_all() {
            return "all".into();
        }
        let mut parts = Vec::new();
        if self.input_helper {
            parts.push("input");
        }
        if self.virtual_mic {
            parts.push("mic");
        }
        if self.virtual_cam {
            parts.push("cam");
        }
        if self.firewall_rules {
            parts.push("firewall");
        }
        parts.join(",")
    }

    pub fn from_cli_arg(raw: &str) -> Option<Self> {
        let mut out = Self::default();
        for tok in raw.split(',').map(|s| s.trim().to_ascii_lowercase()) {
            match tok.as_str() {
                "all" => return Some(Self::all()),
                "input" | "input-helper" => out.input_helper = true,
                "mic" | "vmic" | "virtual-mic" | "vbcable" => out.virtual_mic = true,
                "cam" | "vcam" | "virtual-cam" => out.virtual_cam = true,
                "firewall" | "fw" | "firewall-rules" => out.firewall_rules = true,
                "" => {}
                _ => return None,
            }
        }
        (!out.is_empty()).then_some(out)
    }

    pub fn label(self) -> &'static str {
        if self.is_all() {
            "All WinGlide Helpers"
        } else if self.input_helper && !self.virtual_mic && !self.virtual_cam && !self.firewall_rules
        {
            "Admin Input Helper"
        } else if self.virtual_mic && !self.input_helper && !self.virtual_cam && !self.firewall_rules
        {
            "Virtual Microphone (VB-Audio)"
        } else if self.virtual_cam && !self.input_helper && !self.virtual_mic && !self.firewall_rules
        {
            "Virtual Webcam"
        } else if self.firewall_rules
            && !self.input_helper
            && !self.virtual_mic
            && !self.virtual_cam
        {
            "WinGlide Firewall Rules"
        } else {
            "Selected WinGlide Helpers"
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelperInventory {
    pub probed: bool,
    pub input_helper_status: HelperStatus,
    pub input_helper_files_present: bool,
    pub virtual_mic_driver_infs: Vec<String>,
    pub virtual_mic_pnp_devices: Vec<String>,
    /// Active (`DeviceState == 1`) VB-Audio / WinGlide `MMDevices` registry endpoints.
    /// When `virtual_mic_driver_infs` and `virtual_mic_pnp_devices` are empty, these are stale
    /// Windows Audio ghost entries left behind after driver removal.
    pub virtual_mic_ghost_endpoints: Vec<String>,
    pub virtual_cam_registered: bool,
    pub virtual_cam_dir_exists: bool,
    pub firewall_rule_count: usize,
}

impl Default for HelperInventory {
    fn default() -> Self {
        Self {
            probed: false,
            input_helper_status: HelperStatus::Unknown,
            input_helper_files_present: false,
            virtual_mic_driver_infs: Vec::new(),
            virtual_mic_pnp_devices: Vec::new(),
            virtual_mic_ghost_endpoints: Vec::new(),
            virtual_cam_registered: false,
            virtual_cam_dir_exists: false,
            firewall_rule_count: 0,
        }
    }
}

impl HelperInventory {
    pub fn has_virtual_mic_driver(&self) -> bool {
        !self.virtual_mic_driver_infs.is_empty() || !self.virtual_mic_pnp_devices.is_empty()
    }

    pub fn has_virtual_mic_ghost(&self, audio_inv: &AudioInventory) -> bool {
        !self.has_virtual_mic_driver()
            && (!self.virtual_mic_ghost_endpoints.is_empty()
                || audio_inventory_has_vbcable(audio_inv))
    }

    pub fn has_virtual_cam(&self, vcam_registered_snap: bool) -> bool {
        self.virtual_cam_registered || self.virtual_cam_dir_exists || vcam_registered_snap
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupReport {
    pub ok: bool,
    pub scope_label: String,
    pub removed: Vec<String>,
    pub already_absent: Vec<String>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub reboot_recommended: bool,
    pub log_path: String,
}

impl CleanupReport {
    pub fn summary_line(&self) -> String {
        if !self.errors.is_empty() {
            if !self.removed.is_empty() {
                format!(
                    "Removed {}; some items had issues: {}",
                    self.removed.join(", "),
                    self.errors.join("; ")
                )
            } else {
                format!("Could not finish helper removal: {}", self.errors.join("; "))
            }
        } else if !self.removed.is_empty() {
            let mut s = format!("Removed {}", self.removed.join(", "));
            if self.reboot_recommended {
                s.push_str(". Restart Windows if 'WinGlide Mic' still appears in Sound settings.");
            }
            s
        } else if !self.already_absent.is_empty() {
            format!("Already clean ({} not installed).", self.scope_label)
        } else {
            format!("Finished checking {}.", self.scope_label)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CleanupPhase {
    #[default]
    Idle,
    Running {
        label: String,
    },
    Finished(CleanupReport),
}

struct CleanupRuntime {
    inventory: HelperInventory,
    phase: CleanupPhase,
    pending_toast: Option<(Tone, String)>,
    probing: bool,
}

impl Default for CleanupRuntime {
    fn default() -> Self {
        Self {
            inventory: HelperInventory::default(),
            phase: CleanupPhase::Idle,
            pending_toast: None,
            probing: false,
        }
    }
}

static RUNTIME: OnceLock<Mutex<CleanupRuntime>> = OnceLock::new();
static REVISION: AtomicU64 = AtomicU64::new(1);
static NEEDS_INVENTORY_SYNC: AtomicBool = AtomicBool::new(false);

fn runtime() -> &'static Mutex<CleanupRuntime> {
    RUNTIME.get_or_init(|| Mutex::new(CleanupRuntime::default()))
}

fn bump_rev() {
    REVISION.fetch_add(1, Ordering::AcqRel);
}

pub fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

pub fn inventory() -> HelperInventory {
    runtime()
        .lock()
        .map(|g| g.inventory.clone())
        .unwrap_or_default()
}

pub fn phase() -> CleanupPhase {
    runtime()
        .lock()
        .map(|g| g.phase.clone())
        .unwrap_or_default()
}

pub fn is_running() -> bool {
    matches!(phase(), CleanupPhase::Running { .. })
}

pub fn dismiss_report() {
    if let Ok(mut g) = runtime().lock()
        && matches!(g.phase, CleanupPhase::Finished(_))
    {
        g.phase = CleanupPhase::Idle;
        bump_rev();
    }
}

pub fn take_pending_toast() -> Option<(Tone, String)> {
    runtime()
        .lock()
        .ok()
        .and_then(|mut g| g.pending_toast.take())
}

pub fn take_needs_inventory_sync() -> bool {
    NEEDS_INVENTORY_SYNC.swap(false, Ordering::AcqRel)
}

pub fn uninstall_log_path() -> PathBuf {
    crate::config::data_dir().join("helper-uninstall.log")
}

/// Strictly identifies a `HKLM\...\MMDevices\Audio\{Capture|Render}\{GUID}` entry belonging
/// to VB-Audio Virtual Cable or WinGlide's renamed virtual mic/pipe endpoints.
/// Explicitly refuses any physical hardware or third-party virtual audio device.
pub fn is_vbaudio_or_winglide_mmdevice_entry(desc: &str, iface: &str) -> bool {
    let d = desc.trim().to_ascii_lowercase();
    let i = iface.trim().to_ascii_lowercase();
    let combined = format!("{d} {i}");

    // Hardware & third-party virtual-audio deny-list: NEVER touch these!
    const NEVER_TOUCH: &[&str] = &[
        "realtek",
        "intel",
        "smart sound",
        "poly ",
        "pd200x",
        "razer",
        "lenovo",
        "bluetooth",
        "nvidia",
        "amd ",
        "high definition audio",
        "usb audio",
        "steam streaming",
        "voicemeeter",
    ];
    if NEVER_TOUCH.iter().any(|kw| combined.contains(kw)) {
        return false;
    }

    let desc_match = d.starts_with("winglide mic")
        || d.contains("winglide shared mic")
        || d.contains("winglide internal audio pipe")
        || d.contains("winglide audio bridge")
        || d.contains("vb-audio");

    let iface_match = i.contains("vb-audio")
        || i == "shared laptop microphone"
        || i.contains("keep real speakers selected");

    let cable_pair_match = (d == "cable output"
        || d == "cable input"
        || d.starts_with("cable in 16ch"))
        && (i.is_empty()
            || i.contains("vb-audio")
            || i.contains("virtual cable")
            || i == "shared laptop microphone"
            || i.contains("keep real speakers selected"));

    desc_match || iface_match || cable_pair_match
}

fn is_valid_reg_guid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 38
        && b[0] == b'{'
        && b[37] == b'}'
        && b[1..37]
            .iter()
            .all(|c| c.is_ascii_hexdigit() || *c == b'-')
}

/// Returns true only when `AudioInventory` indicates VB-Audio / WinGlide's own virtual cable
/// (explicitly ignoring third-party virtual audio like Steam Streaming Microphone or VoiceMeeter).
pub fn audio_inventory_has_vbcable(inv: &AudioInventory) -> bool {
    if inv.capture_endpoints.iter().any(|ep| ep.is_winglide_cable) {
        return true;
    }
    inv.detected_virtual_cable.as_deref().is_some_and(|name| {
        let low = name.to_ascii_lowercase();
        low.contains("vb-audio")
            || low.contains("cable input")
            || low.contains("winglide internal audio pipe")
            || low.contains("winglide audio bridge")
    })
}

/// Parses `pnputil /enum-drivers` output and returns ONLY `oem<digits>.inf` packages whose
/// `Provider Name:` matches `VB-Audio`. Never matches Realtek, Intel, NVIDIA, Poly, Razer, etc.
pub fn parse_vbaudio_oem_infs(output: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut published: Option<String> = None;
    let mut is_vbaudio = false;

    let flush = |published: &mut Option<String>, is_vbaudio: &mut bool, found: &mut Vec<String>| {
        if *is_vbaudio
            && let Some(inf) = published.take()
            && is_valid_oem_inf(&inf)
            && !found.iter().any(|x: &String| x.eq_ignore_ascii_case(&inf))
        {
            found.push(inf);
        }
        *published = None;
        *is_vbaudio = false;
    };

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            flush(&mut published, &mut is_vbaudio, &mut found);
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "published name" {
                if published.is_some() {
                    flush(&mut published, &mut is_vbaudio, &mut found);
                }
                published = Some(val.to_string());
            } else if key == "provider name" && val.to_ascii_lowercase().contains("vb-audio") {
                is_vbaudio = true;
            }
        }
    }
    flush(&mut published, &mut is_vbaudio, &mut found);
    found
}

fn is_valid_oem_inf(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    let Some(mid) = low.strip_prefix("oem").and_then(|s| s.strip_suffix(".inf")) else {
        return false;
    };
    !mid.is_empty() && mid.chars().all(|c| c.is_ascii_digit())
}

/// Parses `pnputil /enum-devices /class MEDIA` output and returns ONLY `ROOT\MEDIA\*` device
/// instance IDs whose `Device Description:` or `Manufacturer Name:` matches `VB-Audio`.
pub fn parse_vbaudio_root_media_instances(output: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut instance_id: Option<String> = None;
    let mut is_vbaudio = false;

    let flush =
        |instance_id: &mut Option<String>, is_vbaudio: &mut bool, found: &mut Vec<String>| {
            if *is_vbaudio
                && let Some(id) = instance_id.take()
                && id.to_ascii_uppercase().starts_with(r"ROOT\MEDIA\")
                && !found.iter().any(|x: &String| x.eq_ignore_ascii_case(&id))
            {
                found.push(id);
            }
            *instance_id = None;
            *is_vbaudio = false;
        };

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            flush(&mut instance_id, &mut is_vbaudio, &mut found);
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "instance id" {
                if instance_id.is_some() {
                    flush(&mut instance_id, &mut is_vbaudio, &mut found);
                }
                instance_id = Some(val.to_string());
            } else if matches!(key.as_str(), "device description" | "manufacturer name")
                && val.to_ascii_lowercase().contains("vb-audio")
            {
                is_vbaudio = true;
            }
        }
    }
    flush(&mut instance_id, &mut is_vbaudio, &mut found);
    found
}

/// Returns true iff a Windows Firewall registry rule value (`v2.31|...|Name=...|`) belongs to one
/// of the explicit rules WinGlide creates.
pub fn is_winglide_managed_firewall_rule(reg_value: &str) -> bool {
    let Some(name) = reg_value
        .split('|')
        .find_map(|part| part.strip_prefix("Name="))
    else {
        return false;
    };
    let trimmed = name.trim();
    MANAGED_FIREWALL_RULES
        .iter()
        .any(|r| trimmed.eq_ignore_ascii_case(r))
}

/// Quote a CLI path/argument safely for `ShellExecuteExW` (`lpParameters`).
pub fn quote_cli_arg(value: &str) -> String {
    let clean = value.replace('"', "");
    format!("\"{clean}\"")
}

/// Refresh the helper inventory on a background thread without blocking GPUI.
pub fn refresh_inventory_async() {
    {
        let Ok(mut g) = runtime().lock() else {
            return;
        };
        if g.probing {
            return;
        }
        g.probing = true;
    }
    let _ = std::thread::Builder::new()
        .name("winglide-helper-probe".into())
        .spawn(|| {
            let inv = probe_helper_inventory();
            if let Ok(mut g) = runtime().lock() {
                g.inventory = inv;
                g.probing = false;
            }
            bump_rev();
        });
}

/// Synchronously probe all four WinGlide helper categories (run off the UI thread).
#[cfg(windows)]
pub fn probe_helper_inventory() -> HelperInventory {
    crate::secure_input::invalidate_status_cache();
    let input_helper_status = crate::secure_input::helper_status();
    let input_helper_files_present = crate::secure_input::install_dir_exists();
    let virtual_mic_driver_infs = query_pnputil(&["/enum-drivers"])
        .map(|s| parse_vbaudio_oem_infs(&s))
        .unwrap_or_default();
    let virtual_mic_pnp_devices = query_pnputil(&["/enum-devices", "/class", "MEDIA"])
        .map(|s| parse_vbaudio_root_media_instances(&s))
        .unwrap_or_default();
    let virtual_mic_ghost_endpoints = find_vbaudio_mmdevice_subkeys(true);
    let virtual_cam_registered = crate::cam_bridge::is_vcam_registered();
    let virtual_cam_dir_exists = Path::new(crate::cam_bridge::VCAM_DIR).exists();
    let firewall_rule_count = count_winglide_firewall_rules();

    HelperInventory {
        probed: true,
        input_helper_status,
        input_helper_files_present,
        virtual_mic_driver_infs,
        virtual_mic_pnp_devices,
        virtual_mic_ghost_endpoints,
        virtual_cam_registered,
        virtual_cam_dir_exists,
        firewall_rule_count,
    }
}

#[cfg(not(windows))]
pub fn probe_helper_inventory() -> HelperInventory {
    HelperInventory {
        probed: true,
        input_helper_status: HelperStatus::NotInstalled,
        ..Default::default()
    }
}

/// Start clean helper uninstallation from the GUI:
/// 1. Asks the mesh coordinator to stop active mic/speaker/webcam sharing, restore Windows default
///    mic, unmute any muted speaker, and release `VirtualCameraSession` handles.
/// 2. Spawns one single elevated `winglide.exe --uninstall-helpers=<scope>` process via UAC.
/// 3. Reads back the structured report, logs everything to `helper-uninstall.log`, refreshes all
///    helper/audio/camera inventories, and updates the GUI banner & toast.
#[cfg(windows)]
pub fn spawn_elevated_uninstall(
    scope: HelperScope,
    cmd_tx: Sender<MeshCommand>,
) -> Result<(), String> {
    if scope.is_empty() {
        return Err("No helpers selected to remove".into());
    }
    let exe = std::env::current_exe().map_err(|e| format!("Cannot locate winglide.exe: {e}"))?;
    {
        let mut g = runtime().lock().map_err(|_| "Cleanup lock poisoned".to_string())?;
        if matches!(g.phase, CleanupPhase::Running { .. }) {
            return Err("Helper removal is already in progress".into());
        }
        g.phase = CleanupPhase::Running {
            label: scope.label().to_string(),
        };
    }
    bump_rev();

    let log_path = uninstall_log_path();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let report_path = crate::config::data_dir().join(format!("helper-uninstall-{nonce}.json"));
    let vbcable_temp = std::env::temp_dir().join("winglide-vbcable");

    std::thread::Builder::new()
        .name("winglide-helper-uninstall".into())
        .spawn(move || {
            // Step 1: Ask the live mesh coordinator to gracefully release VB-Cable / VirtualCamera
            // handles BEFORE UAC elevation so drivers & files are never held open.
            let barrier = Arc::new((Mutex::new(false), Condvar::new()));
            let _ = cmd_tx.send(MeshCommand::PrepareHelperUninstall {
                scope,
                done: Arc::clone(&barrier),
            });
            {
                let (lock, cv) = &*barrier;
                if let Ok(mut done) = lock.lock() {
                    let deadline = std::time::Instant::now() + Duration::from_secs(3);
                    while !*done {
                        let rem = deadline.saturating_duration_since(std::time::Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        let Ok((guard, _)) = cv.wait_timeout(done, rem) else {
                            break;
                        };
                        done = guard;
                    }
                }
            }
            // Brief settle pause so OS handles / FrameServer references finish closing.
            std::thread::sleep(Duration::from_millis(200));

            // Step 2: Build elevated CLI arguments preserving the non-elevated user's exact paths.
            let params = format!(
                "--uninstall-helpers={} --report-file={} --log-file={} --vbcable-temp={}",
                scope.to_cli_arg(),
                quote_cli_arg(&report_path.display().to_string()),
                quote_cli_arg(&log_path.display().to_string()),
                quote_cli_arg(&vbcable_temp.display().to_string()),
            );

            match run_elevated_process(&exe, &params) {
                Ok(code) => {
                    let parsed = std::fs::read_to_string(&report_path)
                        .ok()
                        .and_then(|s| serde_json::from_str::<CleanupReport>(&s).ok());
                    let _ = std::fs::remove_file(&report_path);

                    let report = parsed.unwrap_or_else(|| {
                        let mut r = CleanupReport {
                            ok: code == 0,
                            scope_label: scope.label().to_string(),
                            log_path: log_path.display().to_string(),
                            ..Default::default()
                        };
                        if code != 0 {
                            r.errors.push(format!(
                                "Elevated uninstaller exited with code {code}; check helper-uninstall.log"
                            ));
                        }
                        r
                    });
                    let tone = if !report.errors.is_empty() {
                        Tone::Err
                    } else if report.reboot_recommended || !report.warnings.is_empty() {
                        Tone::Warn
                    } else {
                        Tone::Ok
                    };
                    let toast_msg = report.summary_line();
                    crate::secure_input::app_log(format!("Helper uninstall: {toast_msg}"));

                    // Refresh all helper / audio / camera state right away.
                    crate::secure_input::invalidate_status_cache();
                    let fresh_inv = probe_helper_inventory();
                    if let Ok(mut g) = runtime().lock() {
                        g.inventory = fresh_inv;
                        g.phase = CleanupPhase::Finished(report);
                        g.pending_toast = Some((tone, toast_msg));
                    }
                    NEEDS_INVENTORY_SYNC.store(true, Ordering::Release);
                    bump_rev();
                }
                Err(ElevateOutcome::Cancelled) => {
                    let _ = std::fs::remove_file(&report_path);
                    if let Ok(mut g) = runtime().lock() {
                        g.phase = CleanupPhase::Idle;
                        g.pending_toast = Some((
                            Tone::Info,
                            "Windows admin prompt was declined — no helpers were removed".into(),
                        ));
                    }
                    bump_rev();
                }
                Err(ElevateOutcome::Failed(msg)) => {
                    let _ = std::fs::remove_file(&report_path);
                    let mut r = CleanupReport {
                        ok: false,
                        scope_label: scope.label().to_string(),
                        log_path: log_path.display().to_string(),
                        ..Default::default()
                    };
                    r.errors.push(msg.clone());
                    if let Ok(mut g) = runtime().lock() {
                        g.phase = CleanupPhase::Finished(r);
                        g.pending_toast = Some((Tone::Err, msg));
                    }
                    bump_rev();
                }
            }
        })
        .map(|_| ())
        .map_err(|e| format!("Could not start helper removal thread: {e}"))
}

#[cfg(not(windows))]
pub fn spawn_elevated_uninstall(
    _scope: HelperScope,
    _cmd_tx: Sender<MeshCommand>,
) -> Result<(), String> {
    Err("Helper uninstallation is supported on Windows only.".into())
}

/// Entrypoint executed inside the elevated child process (`winglide.exe --uninstall-helpers=...`).
#[cfg(windows)]
pub fn run_elevated_uninstall(
    scope: HelperScope,
    report_json_path: Option<&Path>,
    log_path: Option<&Path>,
    vbcable_temp_dir: Option<&Path>,
) -> Result<CleanupReport, String> {
    require_admin()?;

    let log_file = log_path
        .map(PathBuf::from)
        .unwrap_or_else(uninstall_log_path);
    if let Some(parent) = log_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let mut log_lines: Vec<String> = Vec::new();
    let mut push_log = |msg: &str| {
        let (_, stamp) = crate::config::log_stamps();
        log_lines.push(format!("{stamp} {msg}"));
    };

    push_log(&format!(
        "=== WinGlide v{} Helper Uninstall ({}) ===",
        env!("CARGO_PKG_VERSION"),
        scope.to_cli_arg()
    ));

    let mut report = CleanupReport {
        ok: true,
        scope_label: scope.label().to_string(),
        log_path: log_file.display().to_string(),
        ..Default::default()
    };

    // 1. Admin Input Helper (`WinGlideInput` SYSTEM service + `%ProgramFiles%\WinGlide`)
    if scope.input_helper {
        push_log("--- Step 1: Admin Input Helper (WinGlideInput) ---");
        let st = crate::secure_input::helper_status();
        let dir_exists = crate::secure_input::install_dir_exists();
        if !matches!(st, HelperStatus::Running | HelperStatus::Stopped) && !dir_exists {
            push_log("WinGlideInput service and Program Files folder not present.");
            report.already_absent.push("Admin Input Helper".into());
        } else {
            match crate::secure_input::uninstall_helper() {
                Ok(msg) => {
                    push_log(&format!("OK: {msg}"));
                    report
                        .removed
                        .push("Admin Input Helper (WinGlideInput)".into());
                }
                Err(e) => {
                    push_log(&format!("ERROR: {e}"));
                    report.errors.push(format!("Admin Input Helper: {e}"));
                }
            }
        }
    }

    // 2. Virtual Microphone (`VB-Audio Virtual Cable` ONLY — never touches any other audio driver)
    if scope.virtual_mic {
        push_log("--- Step 2: Virtual Microphone (VB-Audio Virtual Cable ONLY) ---");
        let mut temp_candidates: Vec<PathBuf> = Vec::new();
        if let Some(t) = vbcable_temp_dir {
            temp_candidates.push(t.to_path_buf());
        }
        let own_temp = std::env::temp_dir().join("winglide-vbcable");
        if !temp_candidates.iter().any(|p| p == &own_temp) {
            temp_candidates.push(own_temp);
        }

        let mut vbaudio_driver_touched = false;
        let mut vbaudio_ghosts_removed = 0usize;

        // 2a. Official VB-Audio silent uninstaller (if cached in temp from install).
        for dir in &temp_candidates {
            let setup = dir.join("VBCABLE_Setup_x64.exe");
            if setup.is_file() {
                push_log(&format!("Running official uninstaller: {}", setup.display()));
                match run_hidden_cmd_in(&setup, &["-u", "-h"], Some(dir)) {
                    Ok((code, out)) => {
                        push_log(&format!("VBCABLE_Setup_x64.exe -u -h exit={code} {out}"));
                        vbaudio_driver_touched = true;
                        std::thread::sleep(Duration::from_secs(2));
                    }
                    Err(e) => {
                        push_log(&format!("WARN: official uninstaller launch error: {e}"));
                    }
                }
                break;
            }
        }

        // 2b. Remove ONLY `ROOT\MEDIA\*` PnP devices matching `VB-Audio`.
        if let Some(devs_out) = query_pnputil(&["/enum-devices", "/class", "MEDIA"]) {
            let instances = parse_vbaudio_root_media_instances(&devs_out);
            if instances.is_empty() {
                push_log("No VB-Audio ROOT\\MEDIA devices found.");
            }
            for inst in instances {
                push_log(&format!("pnputil /remove-device {inst}"));
                match run_hidden_cmd(Path::new("pnputil.exe"), &["/remove-device", &inst]) {
                    Ok((code, out)) => {
                        push_log(&format!("  exit={code} {}", out.trim()));
                        vbaudio_driver_touched = true;
                    }
                    Err(e) => {
                        push_log(&format!("  ERROR: {e}"));
                        report
                            .errors
                            .push(format!("Could not remove VB-Audio device {inst}: {e}"));
                    }
                }
            }
        }

        // 2c. Delete ONLY `oem*.inf` driver packages with `Provider Name: VB-Audio`.
        if let Some(drv_out) = query_pnputil(&["/enum-drivers"]) {
            let infs = parse_vbaudio_oem_infs(&drv_out);
            if infs.is_empty() {
                push_log("No VB-Audio driver packages found in Driver Store.");
            }
            for inf in infs {
                push_log(&format!("pnputil /delete-driver {inf} /uninstall /force"));
                match run_hidden_cmd(
                    Path::new("pnputil.exe"),
                    &["/delete-driver", &inf, "/uninstall", "/force"],
                ) {
                    Ok((code, out)) => {
                        push_log(&format!("  exit={code} {}", out.trim()));
                        vbaudio_driver_touched = true;
                        if code != 0 && code != 3010 {
                            report
                                .warnings
                                .push(format!("pnputil /delete-driver {inf} returned {code}"));
                        }
                    }
                    Err(e) => {
                        push_log(&format!("  ERROR: {e}"));
                        report
                            .errors
                            .push(format!("Could not delete VB-Audio driver {inf}: {e}"));
                    }
                }
            }
        }

        // 2d. Remove cached VB-Cable temp installer files & provision script.
        for dir in &temp_candidates {
            if dir.exists() {
                let _ = std::fs::remove_dir_all(dir);
                push_log(&format!("Cleaned temp folder {}", dir.display()));
            }
            if let Some(parent) = dir.parent() {
                let ps1 = parent.join("winglide-provision-mic.ps1");
                if ps1.exists() {
                    let _ = std::fs::remove_file(&ps1);
                }
            }
        }

        // 2e. Purge stale VB-Audio / WinGlide ghost endpoints in `MMDevices\Audio\{Capture|Render}`
        // once 0 VB-Audio driver packages remain (clears lingering "WinGlide Mic" immediately
        // without requiring a Windows restart).
        //
        // Both the purge (which stops Windows audio) and the restart below run only when no app
        // is playing: stopping audio cuts every app's sound and drops the temporary mutes other
        // apps hold, which they then never restore (16 Dec 2026). Otherwise a Windows restart
        // finishes the job.
        let playing_now = crate::audio_bridge::apps_playing_now();
        let may_restart = crate::audio_check::may_restart_audio(&playing_now);
        let mut audio_restart_skipped = false;
        let remaining_infs = query_pnputil(&["/enum-drivers"])
            .map(|s| parse_vbaudio_oem_infs(&s))
            .unwrap_or_default();
        if remaining_infs.is_empty() {
            let stale_keys = find_vbaudio_mmdevice_subkeys(false);
            if !stale_keys.is_empty() && !may_restart {
                push_log(&format!(
                    "Left {} stale WinGlide/VB-Audio MMDevices endpoint key(s): purging them stops Windows audio while {} {} playing.",
                    stale_keys.len(),
                    playing_now.join(", "),
                    if playing_now.len() == 1 { "is" } else { "are" }
                ));
                audio_restart_skipped = true;
            } else if !stale_keys.is_empty() {
                push_log(&format!(
                    "Purging {} stale WinGlide/VB-Audio MMDevices endpoint key(s)...",
                    stale_keys.len()
                ));
                match purge_mmdevice_subkeys(&stale_keys) {
                    Ok((removed_n, details)) => {
                        vbaudio_ghosts_removed = removed_n;
                        push_log(&format!(
                            "Purged {removed_n}/{} stale MMDevices key(s): {}",
                            stale_keys.len(),
                            details.trim()
                        ));
                        if removed_n == 0 {
                            report.warnings.push(
                                "Found stale WinGlide Mic registry keys but Windows kept them locked; restart Windows to clear them"
                                    .into(),
                            );
                            report.reboot_recommended = true;
                        }
                    }
                    Err(e) => {
                        push_log(&format!("WARN: stale MMDevices purge error: {e}"));
                        report.warnings.push(format!(
                            "Restart Windows to clear leftover WinGlide Mic entry ({e})"
                        ));
                        report.reboot_recommended = true;
                    }
                }
            } else {
                push_log("No stale WinGlide/VB-Audio MMDevices endpoint keys found.");
            }
        }

        if vbaudio_driver_touched || vbaudio_ghosts_removed > 0 {
            if vbaudio_ghosts_removed == 0 && !may_restart {
                audio_restart_skipped = true;
            } else if vbaudio_ghosts_removed == 0 {
                // `purge_mmdevice_subkeys` already restarted AudioEndpointBuilder + Audiosrv;
                // if only the driver was removed, restart Audiosrv now.
                push_log("Restarting Windows Audio service (Audiosrv)...");
                let _ = run_hidden_cmd(
                    Path::new("powershell.exe"),
                    &[
                        "-NoProfile",
                        "-WindowStyle",
                        "Hidden",
                        "-Command",
                        "Restart-Service -Name Audiosrv -Force -ErrorAction SilentlyContinue",
                    ],
                );
                std::thread::sleep(Duration::from_millis(900));
            }

            let remaining_after = query_pnputil(&["/enum-drivers"])
                .map(|s| parse_vbaudio_oem_infs(&s))
                .unwrap_or_default();
            let active_ghosts_after = find_vbaudio_mmdevice_subkeys(true);
            if remaining_after.is_empty() && active_ghosts_after.is_empty() {
                push_log("Verified: 0 VB-Audio driver packages and 0 active ghost endpoints remain.");
            } else {
                if !remaining_after.is_empty() {
                    push_log(&format!(
                        "WARN: VB-Audio driver packages still listed (will finish on reboot): {}",
                        remaining_after.join(", ")
                    ));
                    report.warnings.push(format!(
                        "VB-Audio driver ({}) scheduled for removal on next Windows restart",
                        remaining_after.join(", ")
                    ));
                    report.reboot_recommended = true;
                }
                if !active_ghosts_after.is_empty() {
                    push_log(&format!(
                        "WARN: {} active WinGlide Mic ghost endpoint(s) still present until reboot.",
                        active_ghosts_after.len()
                    ));
                    report.reboot_recommended = true;
                }
            }
            if vbaudio_driver_touched {
                report
                    .removed
                    .push("Virtual Microphone (VB-Audio Virtual Cable)".into());
            } else {
                report
                    .removed
                    .push("Virtual Microphone (stale WinGlide Mic entry)".into());
            }
        } else if !audio_restart_skipped {
            report.already_absent.push("Virtual Microphone".into());
        }
        // Outside the branch above: a purge left for a restart touched nothing, yet the stale
        // entries are still there and must be reported.
        if audio_restart_skipped {
            let note = crate::audio_check::audio_restart_skipped_note(&playing_now);
            push_log(&note);
            report.warnings.push(note);
            report.reboot_recommended = true;
        }
    }

    // 3. Virtual Webcam (`winglide_vcam.dll` COM CLSID + `C:\ProgramData\WinGlide`)
    if scope.virtual_cam {
        push_log("--- Step 3: Virtual Webcam (winglide_vcam.dll) ---");
        let dll = Path::new(crate::cam_bridge::VCAM_DLL_DST);
        let dir = Path::new(crate::cam_bridge::VCAM_DIR);
        let reg_before = crate::cam_bridge::is_vcam_registered();
        if !reg_before && !dll.exists() && !dir.exists() {
            push_log("Virtual webcam DLL, registry entry, and ProgramData folder not present.");
            report.already_absent.push("Virtual Webcam".into());
        } else {
            if dll.exists() {
                push_log(&format!("regsvr32.exe /u /s {}", dll.display()));
                match run_hidden_cmd(Path::new("regsvr32.exe"), &["/u", "/s", crate::cam_bridge::VCAM_DLL_DST]) {
                    Ok((code, _)) => push_log(&format!("  regsvr32 /u exit={code}")),
                    Err(e) => push_log(&format!("  WARN: regsvr32 /u error: {e}")),
                }
            }
            // Always clean up HKLM CLSID directly in case the DLL was already deleted or moved.
            delete_vcam_clsid_registry();
            push_log(&format!(
                "Deleted HKLM\\SOFTWARE\\Classes\\CLSID\\{}",
                crate::cam_bridge::VCAM_CLSID_STR
            ));

            let mut dir_removed = !dir.exists();
            for _ in 0..6 {
                if !dir.exists() {
                    dir_removed = true;
                    break;
                }
                if std::fs::remove_dir_all(dir).is_ok() {
                    dir_removed = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }

            if dir_removed {
                push_log(&format!("Removed {}", dir.display()));
                report.removed.push("Virtual Webcam (WinGlide Camera)".into());
            } else {
                push_log(&format!(
                    "WARN: {} is still locked by another app (Zoom/Teams/Camera).",
                    dir.display()
                ));
                report.removed.push("Virtual Webcam registration".into());
                report.warnings.push(
                    "Close camera apps (Zoom/Teams/Camera) or restart Windows to delete C:\\ProgramData\\WinGlide\\winglide_vcam.dll"
                        .into(),
                );
            }
        }
    }

    // 4. Windows Firewall Rules (only WinGlide-managed rules)
    if scope.firewall_rules {
        push_log("--- Step 4: Windows Firewall Rules ---");
        let before = count_winglide_firewall_rules();
        if before == 0 {
            push_log("No WinGlide firewall rules found.");
            report.already_absent.push("WinGlide Firewall Rules".into());
        } else {
            for rule_name in MANAGED_FIREWALL_RULES {
                let arg = format!("name={rule_name}");
                let _ = run_hidden_cmd(
                    Path::new("netsh.exe"),
                    &["advfirewall", "firewall", "delete", "rule", &arg],
                );
            }
            let after = count_winglide_firewall_rules();
            push_log(&format!("Firewall rules before={before}, after={after}"));
            if after < before {
                report.removed.push("WinGlide Firewall Rules".into());
            } else {
                report
                    .warnings
                    .push("Some WinGlide firewall rules could not be deleted".into());
            }
        }
    }

    report.ok = report.errors.is_empty();
    push_log(&format!("Summary: {}", report.summary_line()));

    let _ = std::fs::write(&log_file, log_lines.join("\r\n") + "\r\n");
    if let Some(rp) = report_json_path {
        if let Some(parent) = rp.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&report) {
            let _ = std::fs::write(rp, json);
        }
    }

    Ok(report)
}

#[cfg(not(windows))]
pub fn run_elevated_uninstall(
    _scope: HelperScope,
    _report_json_path: Option<&Path>,
    _log_path: Option<&Path>,
    _vbcable_temp_dir: Option<&Path>,
) -> Result<CleanupReport, String> {
    Err("Helper uninstallation is supported on Windows only.".into())
}

// =========================================================================
// Windows Low-Level Helpers (Zero Forbidden cpal Calls)
// =========================================================================

#[cfg(windows)]
enum ElevateOutcome {
    Cancelled,
    Failed(String),
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn require_admin() -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::IsUserAnAdmin;
    if unsafe { IsUserAnAdmin() } == 0 {
        return Err("Administrator rights are required to uninstall WinGlide helpers".into());
    }
    Ok(())
}

#[cfg(windows)]
fn run_elevated_process(exe: &Path, params: &str) -> Result<u32, ElevateOutcome> {
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    let verb = wide("runas");
    let file: Vec<u16> = exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let args = wide(params);
    unsafe {
        let mut sei: SHELLEXECUTEINFOW = zeroed();
        sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = args.as_ptr();
        sei.nShow = 0; // SW_HIDE
        if ShellExecuteExW(&mut sei) == 0 {
            let err = GetLastError();
            return Err(if err == ERROR_CANCELLED {
                ElevateOutcome::Cancelled
            } else {
                ElevateOutcome::Failed(format!("Could not start the Windows admin prompt (error {err})"))
            });
        }
        if sei.hProcess.is_null() {
            return Err(ElevateOutcome::Failed(
                "The elevated helper uninstaller did not start".into(),
            ));
        }
        WaitForSingleObject(sei.hProcess, 180_000);
        let mut code = 1u32;
        GetExitCodeProcess(sei.hProcess, &mut code);
        CloseHandle(sei.hProcess);
        Ok(code)
    }
}

#[cfg(windows)]
fn run_hidden_cmd(program: &Path, args: &[&str]) -> Result<(i32, String), String> {
    run_hidden_cmd_in(program, args, None)
}

#[cfg(windows)]
fn run_hidden_cmd_in(
    program: &Path,
    args: &[&str],
    workdir: Option<&Path>,
) -> Result<(i32, String), String> {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).creation_flags(0x0800_0000);
    if let Some(dir) = workdir {
        cmd.current_dir(dir);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("Failed to run {}: {e}", program.display()))?;
    let code = out.status.code().unwrap_or(-1);
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.stderr.is_empty() {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&String::from_utf8_lossy(&out.stderr));
    }
    Ok((code, text))
}

#[cfg(windows)]
fn query_pnputil(args: &[&str]) -> Option<String> {
    run_hidden_cmd(Path::new("pnputil.exe"), args)
        .ok()
        .map(|(_, text)| text)
}

#[cfg(windows)]
fn delete_vcam_clsid_registry() {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RegDeleteTreeW};
    use windows::core::PCWSTR;
    let key = wide(&format!(
        r"SOFTWARE\Classes\CLSID\{}",
        crate::cam_bridge::VCAM_CLSID_STR
    ));
    unsafe {
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(key.as_ptr()));
    }
}

/// Scans `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\{Capture|Render}` and
/// returns relative HKLM subkey paths matching `is_vbaudio_or_winglide_mmdevice_entry`.
/// When `active_only` is true, returns only `DeviceState == 1` entries (currently visible in
/// Windows Sound); when false, returns all states so stale disabled/ghost keys are purged cleanly.
#[cfg(windows)]
fn find_vbaudio_mmdevice_subkeys(active_only: bool) -> Vec<String> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_SZ, RegCloseKey, RegEnumKeyExW,
        RegOpenKeyExW, RegQueryValueExW,
    };

    unsafe fn query_sz(hkey: HKEY, val_name: &str) -> Option<String> {
        let vn = wide(val_name);
        let mut ty: u32 = 0;
        let mut cb: u32 = 0;
        if unsafe {
            RegQueryValueExW(
                hkey,
                vn.as_ptr(),
                std::ptr::null(),
                &mut ty,
                std::ptr::null_mut(),
                &mut cb,
            )
        } != 0
            || ty != REG_SZ
            || !(2..=1024).contains(&cb)
        {
            return None;
        }
        let mut buf = vec![0u16; (cb as usize) / 2 + 1];
        if unsafe {
            RegQueryValueExW(
                hkey,
                vn.as_ptr(),
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut cb,
            )
        } != 0
        {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    let mut out = Vec::new();
    for branch in ["Capture", "Render"] {
        let base = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\{branch}");
        let base_w = wide(&base);
        let mut root_key: HKEY = std::ptr::null_mut();
        if unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                base_w.as_ptr(),
                0,
                KEY_READ,
                &mut root_key,
            )
        } != 0
        {
            continue;
        }
        let mut idx = 0u32;
        loop {
            let mut sub_buf = [0u16; 96];
            let mut sub_len = sub_buf.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    root_key,
                    idx,
                    sub_buf.as_mut_ptr(),
                    &mut sub_len,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if rc != 0 {
                break;
            }
            idx += 1;
            let guid = String::from_utf16_lossy(&sub_buf[..sub_len as usize]);
            if !is_valid_reg_guid(&guid) {
                continue;
            }
            let sub_w = wide(&guid);
            let mut ep_key: HKEY = std::ptr::null_mut();
            if unsafe { RegOpenKeyExW(root_key, sub_w.as_ptr(), 0, KEY_READ, &mut ep_key) } == 0 {
                let mut state: u32 = 0;
                let mut st_ty: u32 = 0;
                let mut st_cb = std::mem::size_of::<u32>() as u32;
                let st_name = wide("DeviceState");
                let has_state = unsafe {
                    RegQueryValueExW(
                        ep_key,
                        st_name.as_ptr(),
                        std::ptr::null(),
                        &mut st_ty,
                        &mut state as *mut u32 as *mut u8,
                        &mut st_cb,
                    )
                } == 0
                    && st_ty == REG_DWORD;
                if !active_only || (has_state && state == 1) {
                    let mut prop_key: HKEY = std::ptr::null_mut();
                    let prop_w = wide("Properties");
                    if unsafe { RegOpenKeyExW(ep_key, prop_w.as_ptr(), 0, KEY_READ, &mut prop_key) }
                        == 0
                    {
                        let desc =
                            unsafe { query_sz(prop_key, "{a45c254e-df1c-4efd-8020-67d146a850e0},2") }
                                .unwrap_or_default();
                        let iface26 =
                            unsafe { query_sz(prop_key, "{b3f8fa53-0004-438e-9003-51a46e139bfc},26") };
                        let iface6 =
                            unsafe { query_sz(prop_key, "{b3f8fa53-0004-438e-9003-51a46e139bfc},6") };
                        unsafe { RegCloseKey(prop_key) };
                        let iface = iface26.or(iface6).unwrap_or_default();
                        if is_vbaudio_or_winglide_mmdevice_entry(&desc, &iface) {
                            out.push(format!(r"{base}\{guid}"));
                        }
                    }
                }
                unsafe { RegCloseKey(ep_key) };
            }
        }
        unsafe { RegCloseKey(root_key) };
    }
    out
}

/// Takes ownership of and deletes ONLY the pre-validated VB-Audio / WinGlide `MMDevices` subkeys
/// while `Audiosrv` & `AudioEndpointBuilder` are paused, then restarts both services in `finally`.
#[cfg(windows)]
fn purge_mmdevice_subkeys(subkeys: &[String]) -> Result<(usize, String), String> {
    if subkeys.is_empty() {
        return Ok((0, String::new()));
    }
    // Defense-in-depth: validate every single path is an exact MMDevices\Audio\{Capture|Render}\{GUID}.
    let mut safe_keys = Vec::new();
    for k in subkeys {
        let valid_prefix = k.starts_with(r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\{")
            || k.starts_with(r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{");
        let guid_ok = k.rsplit('\\').next().is_some_and(is_valid_reg_guid);
        if valid_prefix && guid_ok && !k.contains('\'') && !k.contains('"') {
            safe_keys.push(k.as_str());
        }
    }
    if safe_keys.is_empty() {
        return Ok((0, String::new()));
    }

    let ps_array = safe_keys
        .iter()
        .map(|k| format!("'{k}'"))
        .collect::<Vec<_>>()
        .join(", ");

    let script = format!(
        r#"$ErrorActionPreference = 'Continue'
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class WinGlidePurgePriv {{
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
    struct TOKEN_PRIVILEGES {{ public int PrivilegeCount; public long Luid; public int Attributes; }}
    public static void Enable(string name) {{
        IntPtr hTok;
        if (!OpenProcessToken(GetCurrentProcess(), 0x0028, out hTok)) return;
        try {{
            long luid;
            if (LookupPrivilegeValue(null, name, out luid)) {{
                TOKEN_PRIVILEGES tp = new TOKEN_PRIVILEGES {{ PrivilegeCount = 1, Luid = luid, Attributes = 0x00000002 }};
                AdjustTokenPrivileges(hTok, false, ref tp, 0, IntPtr.Zero, IntPtr.Zero);
            }}
        }} finally {{ CloseHandle(hTok); }}
    }}
}}
"@
[WinGlidePurgePriv]::Enable('SeTakeOwnershipPrivilege')
[WinGlidePurgePriv]::Enable('SeRestorePrivilege')
[WinGlidePurgePriv]::Enable('SeSecurityPrivilege')

function Grant-Tree([string]$subPath) {{
    $admins = New-Object System.Security.Principal.SecurityIdentifier('S-1-5-32-544')
    $rule = New-Object System.Security.AccessControl.RegistryAccessRule($admins, 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow')
    foreach ($p in @($subPath, "$subPath\Properties", "$subPath\FxProperties")) {{
        $rk = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($p, [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree, [System.Security.AccessControl.RegistryRights]::TakeOwnership)
        if ($rk) {{
            $acl = $rk.GetAccessControl([System.Security.AccessControl.AccessControlSections]::Owner)
            $acl.SetOwner($admins)
            $rk.SetAccessControl($acl)
            $rk.Close()
        }}
        $rk2 = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($p, [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree, [System.Security.AccessControl.RegistryRights]::ChangePermissions -bor [System.Security.AccessControl.RegistryRights]::ReadKey)
        if ($rk2) {{
            $acl2 = $rk2.GetAccessControl()
            $acl2.SetAccessRule($rule)
            $rk2.SetAccessControl($acl2)
            $rk2.Close()
        }}
    }}
}}

$targets = @({ps_array})
$removed = 0
try {{
    Stop-Service -Name Audiosrv -Force -ErrorAction SilentlyContinue
    Stop-Service -Name AudioEndpointBuilder -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 350
    foreach ($sub in $targets) {{
        Grant-Tree $sub
        $psPath = "HKLM:\$sub"
        if (Test-Path $psPath) {{
            Remove-Item -LiteralPath $psPath -Recurse -Force -ErrorAction SilentlyContinue
            if (-not (Test-Path $psPath)) {{
                $removed++
                Write-Output "DELETED:$sub"
            }} else {{
                Write-Output "LOCKED:$sub"
            }}
        }}
    }}
}} finally {{
    Start-Service -Name AudioEndpointBuilder -ErrorAction SilentlyContinue
    Start-Service -Name Audiosrv -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 700
}}
Write-Output "PURGED_COUNT=$removed"
"#
    );

    let script_path = std::env::temp_dir().join(format!(
        "winglide-purge-mmdevices-{}.ps1",
        std::process::id()
    ));
    std::fs::write(&script_path, &script)
        .map_err(|e| format!("Could not write MMDevices purge script: {e}"))?;
    let script_str = script_path.to_string_lossy().into_owned();
    let res = run_hidden_cmd(
        Path::new("powershell.exe"),
        &[
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
            &script_str,
        ],
    );
    let _ = std::fs::remove_file(&script_path);
    let (code, out) = res?;
    let count = out
        .lines()
        .find_map(|l| l.trim().strip_prefix("PURGED_COUNT="))
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(0);
    if code != 0 && count == 0 {
        return Err(format!("PowerShell exited {code}: {}", out.trim()));
    }
    Ok((count, out))
}

#[cfg(windows)]
fn count_winglide_firewall_rules() -> usize {
    use windows::Win32::Foundation::ERROR_NO_MORE_ITEMS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegEnumValueW, RegOpenKeyExW,
    };
    use windows::core::{PCWSTR, PWSTR};

    let subkey = wide(r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules");
    let mut hkey = HKEY::default();
    let open = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    };
    if open.is_err() {
        return 0;
    }

    let mut count = 0usize;
    let mut name_buf = vec![0u16; 512];
    let mut data_buf = vec![0u8; 4096];
    let mut idx = 0u32;

    loop {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut reg_type = 0u32;
        let res = unsafe {
            RegEnumValueW(
                hkey,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut reg_type),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if res == ERROR_NO_MORE_ITEMS {
            break;
        }
        idx = idx.saturating_add(1);
        if res.is_err() || reg_type != REG_SZ.0 || data_len < 2 {
            continue;
        }
        let u16_len = (data_len as usize) / 2;
        let mut wide_chars = Vec::with_capacity(u16_len);
        for chunk in data_buf[..(u16_len * 2)].as_chunks::<2>().0 {
            let ch = u16::from_le_bytes(*chunk);
            if ch == 0 {
                break;
            }
            wide_chars.push(ch);
        }
        let val = String::from_utf16_lossy(&wide_chars);
        if is_winglide_managed_firewall_rule(&val) {
            count += 1;
        }
    }

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_vbaudio_oem_infs_matches_only_vb_audio_provider() {
        let sample = "\
Microsoft PnP Utility\r\n\
\r\n\
Published Name:     oem117.inf\r\n\
Original Name:      alderlakedmasecextension.inf\r\n\
Provider Name:      INTEL\r\n\
Class Name:         Extension\r\n\
\r\n\
Published Name:     oem42.inf\r\n\
Original Name:      vbaudio_cable64_win7.inf\r\n\
Provider Name:      VB-Audio Software\r\n\
Class Name:         MEDIA\r\n\
\r\n\
Published Name:     oem9.inf\r\n\
Original Name:      realtek.inf\r\n\
Provider Name:      Realtek Semiconductor Corp.\r\n\
Class Name:         MEDIA\r\n\
\r\n\
Published Name:     oem77.inf\r\n\
Original Name:      vbaudio_cable64_win7.inf\r\n\
Provider Name:      VB-Audio\r\n\
Class Name:         MEDIA\r\n";

        assert_eq!(parse_vbaudio_oem_infs(sample), vec!["oem42.inf", "oem77.inf"]);
    }

    #[test]
    fn parse_vbaudio_root_media_never_touches_physical_audio_devices() {
        let sample = "\
Microsoft PnP Utility\r\n\
\r\n\
Instance ID:                USB\\VID_1532&PID_056A&MI_00\\6&736ada9&0&0000\r\n\
Device Description:         Razer Seiren V3 Mini\r\n\
Class Name:                 MEDIA\r\n\
Manufacturer Name:          (Generic USB Audio)\r\n\
\r\n\
Instance ID:                BTHENUM\\{0000110b}\\7&abc\r\n\
Device Description:         Poly Sync 20-M\r\n\
Class Name:                 MEDIA\r\n\
Manufacturer Name:          Microsoft\r\n\
\r\n\
Instance ID:                HDAUDIO\\FUNC_01&VEN_10EC\\4&123\r\n\
Device Description:         Realtek(R) Audio\r\n\
Manufacturer Name:          Realtek\r\n\
\r\n\
Instance ID:                ROOT\\MEDIA\\0000\r\n\
Device Description:         VB-Audio Virtual Cable\r\n\
Class Name:                 MEDIA\r\n\
Manufacturer Name:          VB-Audio Software\r\n\
\r\n\
Instance ID:                USB\\VID_9999&PID_0001\\1\r\n\
Device Description:         VB-Audio Fake USB Device\r\n\
Manufacturer Name:          VB-Audio Software\r\n";

        assert_eq!(
            parse_vbaudio_root_media_instances(sample),
            vec![r"ROOT\MEDIA\0000"]
        );
    }

    #[test]
    fn firewall_rule_matcher_is_strictly_scoped_to_winglide_rules() {
        let app_rule = "v2.31|Action=Allow|Active=TRUE|Dir=In|Profile=Private|Profile=Public|App=C:\\Users\\bopar\\AppData\\Local\\winglide\\bin\\winglide.exe|Name=WinGlide App|";
        let lan_rule = "v2.31|Action=Allow|Active=TRUE|Dir=In|Protocol=6|LPort=24840|Name=WinGlide LAN|";
        let udp_rule = "v2.31|Action=Allow|Active=TRUE|Dir=In|Protocol=17|LPort=24840|Name=WinGlide Direct UDP & Discovery|";
        let installer_rule = "v2.31|Action=Allow|Active=TRUE|Dir=In|Name=WinGlide|";
        let unrelated = "v2.31|Action=Allow|Active=TRUE|Dir=In|Name=Core Networking - DNS|";

        assert!(is_winglide_managed_firewall_rule(app_rule));
        assert!(is_winglide_managed_firewall_rule(lan_rule));
        assert!(is_winglide_managed_firewall_rule(udp_rule));
        assert!(is_winglide_managed_firewall_rule(installer_rule));
        assert!(!is_winglide_managed_firewall_rule(unrelated));
    }

    #[test]
    fn scope_cli_roundtrip_and_validation() {
        assert_eq!(HelperScope::all().to_cli_arg(), "all");
        assert_eq!(HelperScope::from_cli_arg("all"), Some(HelperScope::all()));
        assert_eq!(
            HelperScope::from_cli_arg("input,cam"),
            Some(HelperScope {
                input_helper: true,
                virtual_mic: false,
                virtual_cam: true,
                firewall_rules: false,
            })
        );
        assert_eq!(HelperScope::from_cli_arg("mic"), Some(HelperScope::virtual_mic()));
        assert_eq!(HelperScope::from_cli_arg("unknown"), None);
        assert_eq!(HelperScope::from_cli_arg(""), None);
    }

    #[test]
    fn audio_inventory_vbcable_detection_ignores_steam_and_realtek() {
        let mut inv = AudioInventory {
            detected_virtual_cable: Some("Steam Streaming Microphone".into()),
            ..Default::default()
        };
        assert!(!audio_inventory_has_vbcable(&inv));

        inv.detected_virtual_cable = Some("CABLE Input (VB-Audio Virtual Cable)".into());
        assert!(audio_inventory_has_vbcable(&inv));
    }

    #[test]
    fn cleanup_report_summary_formats_removed_clean_and_errors() {
        let r_ok = CleanupReport {
            ok: true,
            scope_label: "All WinGlide Helpers".into(),
            removed: vec![
                "Admin Input Helper (WinGlideInput)".into(),
                "Virtual Microphone (VB-Audio Virtual Cable)".into(),
            ],
            reboot_recommended: true,
            ..Default::default()
        };
        let line = r_ok.summary_line();
        assert!(line.contains("Admin Input Helper"));
        assert!(line.contains("Restart Windows"));

        let r_clean = CleanupReport {
            ok: true,
            scope_label: "All WinGlide Helpers".into(),
            already_absent: vec!["Admin Input Helper".into()],
            ..Default::default()
        };
        assert!(r_clean.summary_line().contains("Already clean"));

        let r_err = CleanupReport {
            ok: false,
            scope_label: "Virtual Webcam".into(),
            errors: vec!["access denied".into()],
            ..Default::default()
        };
        assert!(r_err.summary_line().contains("access denied"));
    }

    #[test]
    fn probe_helper_inventory_completes_cleanly() {
        let inv = probe_helper_inventory();
        assert!(inv.probed);
    }

    #[test]
    fn mmdevice_ghost_matcher_only_matches_vbaudio_and_winglide_endpoints() {
        assert!(is_vbaudio_or_winglide_mmdevice_entry(
            "WinGlide Mic (AMRITPAL-SCAR16)",
            "Shared Laptop Microphone"
        ));
        assert!(is_vbaudio_or_winglide_mmdevice_entry(
            "WinGlide Internal Audio Pipe",
            "Internal — Keep Real Speakers Selected"
        ));
        assert!(is_vbaudio_or_winglide_mmdevice_entry(
            "CABLE Output",
            "VB-Audio Virtual Cable"
        ));
        assert!(is_vbaudio_or_winglide_mmdevice_entry(
            "CABLE In 16ch",
            "VB-Audio Virtual Cable"
        ));

        // Real hardware & unrelated virtual devices must NEVER match!
        assert!(!is_vbaudio_or_winglide_mmdevice_entry(
            "Microphone Array",
            "Intel® Smart Sound Technology for Digital Microphones"
        ));
        assert!(!is_vbaudio_or_winglide_mmdevice_entry(
            "Microphone",
            "PD200X Podcast Microphone"
        ));
        assert!(!is_vbaudio_or_winglide_mmdevice_entry(
            "Speakers",
            "Poly Sync 20-M"
        ));
        assert!(!is_vbaudio_or_winglide_mmdevice_entry(
            "Speakers",
            "Realtek(R) Audio"
        ));
        assert!(!is_vbaudio_or_winglide_mmdevice_entry(
            "Microphone",
            "Razer Seiren V3 Mini"
        ));
        assert!(!is_vbaudio_or_winglide_mmdevice_entry(
            "Steam Streaming Microphone",
            "Steam Streaming Speakers"
        ));
        assert!(!is_vbaudio_or_winglide_mmdevice_entry(
            "VoiceMeeter Output",
            "VB-Audio VoiceMeeter VAIO"
        ));
    }

    #[test]
    fn app_views_never_references_missing_trash_2_icon() {
        let src = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join("app_views.rs"),
        )
        .expect("read app_views.rs");
        assert!(
            !src.contains("\"trash-2\""),
            "gpui-kit-assets 0.10.0 uses 'trash', not 'trash-2'"
        );
    }

    #[test]
    fn powershell_encoded_commands_never_use_url_safe_no_pad_base64() {
        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(&src_dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let full = std::fs::read_to_string(&path).unwrap();
            let prod = full.split("#[cfg(test)]").next().unwrap_or(&full);
            if prod.contains("-EncodedCommand") {
                assert!(
                    !prod.contains("crypto::b64_encode"),
                    "{} passes URL_SAFE_NO_PAD base64 to PowerShell -EncodedCommand",
                    path.display()
                );
            }
        }
    }
}
