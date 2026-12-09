//! Automatic updates from GitHub Releases (shared module used by WinGlide, Phrasebar & Voicebar).
//!
//! Flow: a background thread checks `releases/latest` ~45 s after launch and every 4 h (or on
//! demand) -> downloads the `*-windows-x64-setup.exe` asset into `<data>/updates` -> verifies its
//! SHA-256 (GitHub's asset `digest`, or the CI-published `<asset>.sha256`) -> marks it `Ready`.
//! The UI loop installs it silently ONLY when the app is idle and the user has been away from the
//! keyboard for a while; the installer then relaunches the app in the tray (`/RELAUNCH=1`).

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const APP_NAME: &str = "WinGlide";
pub const REPO: &str = "boparaiamrit/winglide";
/// Path fragment identifying a per-user installed copy (portable / dev builds never self-install).
const INSTALL_DIR_MARKER: &str = "\\winglide\\bin\\";
const SETUP_SUFFIX: &str = "-windows-x64-setup.exe";
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(45);
const CHECK_INTERVAL: Duration = Duration::from_secs(4 * 3600);
const RETRY_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// Seconds without keyboard/mouse input before an update installs on its own.
pub const IDLE_BEFORE_INSTALL_SECS: u64 = 90;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum UpdateStatus {
    #[default]
    NotChecked,
    Checking,
    UpToDate {
        latest: String,
    },
    Downloading {
        version: String,
        done: u64,
        total: u64,
    },
    Ready {
        version: String,
        path: PathBuf,
    },
    Installing {
        version: String,
    },
    /// A newer release exists but this copy cannot self-install (portable/dev build or non-Windows).
    Available {
        version: String,
        url: String,
    },
    Failed(String),
}

impl UpdateStatus {
    pub fn label(&self) -> String {
        let cur = env!("CARGO_PKG_VERSION");
        match self {
            Self::NotChecked => format!("v{cur} · checks automatically"),
            Self::Checking => "Checking GitHub for updates…".into(),
            Self::UpToDate { .. } => format!("Up to date · v{cur}"),
            Self::Downloading {
                version,
                done,
                total,
            } => {
                let pct = if *total > 0 {
                    (*done as f64 / *total as f64 * 100.0).round() as u32
                } else {
                    0
                };
                format!("Downloading v{version} · {pct}%")
            }
            Self::Ready { version, .. } => format!("v{version} ready · installs when idle"),
            Self::Installing { version } => format!("Installing v{version}…"),
            Self::Available { version, .. } => format!("v{version} available"),
            Self::Failed(e) => format!("Update check failed · {e}"),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}

struct Shared {
    status: Mutex<UpdateStatus>,
    check_now: AtomicBool,
    install_now: AtomicBool,
    enabled: AtomicBool,
    started: AtomicBool,
    last_install_attempt: Mutex<Option<Instant>>,
}

fn shared() -> &'static Shared {
    static S: OnceLock<Shared> = OnceLock::new();
    S.get_or_init(|| Shared {
        status: Mutex::new(UpdateStatus::NotChecked),
        check_now: AtomicBool::new(false),
        install_now: AtomicBool::new(false),
        enabled: AtomicBool::new(true),
        started: AtomicBool::new(false),
        last_install_attempt: Mutex::new(None),
    })
}

pub fn status() -> UpdateStatus {
    shared().status.lock().map(|s| s.clone()).unwrap_or_default()
}

fn set_status(next: UpdateStatus) {
    if let Ok(mut s) = shared().status.lock() {
        *s = next;
    }
}

pub fn set_enabled(on: bool) {
    shared().enabled.store(on, Ordering::Release);
    if on {
        shared().check_now.store(true, Ordering::Release);
    }
}

/// Force an immediate check (tray "Check for Updates" / Settings "Check Now").
pub fn check_now() {
    shared().check_now.store(true, Ordering::Release);
}

/// User clicked "Restart & Update": install the ready update at the next UI tick.
pub fn request_install_now() {
    shared().install_now.store(true, Ordering::Release);
}

/// Start the background checker once per process.
pub fn start(enabled: bool, data_dir: PathBuf) {
    let sh = shared();
    sh.enabled.store(enabled, Ordering::Release);
    if sh.started.swap(true, Ordering::AcqRel) {
        return;
    }
    let updates_dir = data_dir.join("updates");
    cleanup_stale_downloads(&updates_dir);
    let _ = std::thread::Builder::new()
        .name(format!("{}-updater", APP_NAME.to_ascii_lowercase()))
        .spawn(move || {
            let mut next_check = Instant::now() + FIRST_CHECK_DELAY;
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let forced = sh.check_now.swap(false, Ordering::AcqRel);
                let enabled = sh.enabled.load(Ordering::Acquire);
                if !forced && (!enabled || Instant::now() < next_check) {
                    continue;
                }
                if !forced
                    && matches!(
                        status(),
                        UpdateStatus::Ready { .. }
                            | UpdateStatus::Installing { .. }
                            | UpdateStatus::Downloading { .. }
                    )
                {
                    next_check = Instant::now() + CHECK_INTERVAL;
                    continue;
                }
                set_status(UpdateStatus::Checking);
                match check_and_download(&updates_dir) {
                    Ok(s) => {
                        set_status(s);
                        next_check = Instant::now() + CHECK_INTERVAL;
                    }
                    Err(e) => {
                        set_status(UpdateStatus::Failed(e));
                        next_check = Instant::now() + RETRY_INTERVAL;
                    }
                }
            }
        });
}

/// `true` when this process runs from the per-user installed folder on Windows.
pub fn can_self_install() -> bool {
    if !cfg!(windows) {
        return false;
    }
    std::env::current_exe()
        .map(|p| {
            p.to_string_lossy()
                .to_ascii_lowercase()
                .contains(&INSTALL_DIR_MARKER.to_ascii_lowercase())
        })
        .unwrap_or(false)
}

fn parse_version(v: &str) -> Vec<u64> {
    v.trim()
        .trim_start_matches(['v', 'V'])
        .split(['.', '-', '+'])
        .take(3)
        .map(|part| {
            part.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0)
        })
        .collect()
}

/// Semantic-version comparison: is `remote` strictly newer than `local`?
pub fn is_newer(remote: &str, local: &str) -> bool {
    let mut r = parse_version(remote);
    let mut l = parse_version(local);
    r.resize(3, 0);
    l.resize(3, 0);
    r > l
}

fn http() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .user_agent(format!(
            "{APP_NAME}-updater/{}",
            env!("CARGO_PKG_VERSION")
        ))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20 * 60))
        .build()
        .map_err(|e| format!("HTTP client: {e}"))
}

fn sha256_file(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(hex_lower(&h.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn normalize_sha(s: &str) -> Option<String> {
    let token = s
        .split_whitespace()
        .next()?
        .trim_start_matches("sha256:")
        .to_ascii_lowercase();
    (token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit())).then_some(token)
}

fn check_and_download(updates_dir: &Path) -> Result<UpdateStatus, String> {
    let client = http()?;
    let resp = client
        .get(format!("https://api.github.com/repos/{REPO}/releases/latest"))
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(25))
        .send()
        .map_err(|_| "GitHub unreachable".to_string())?;
    if resp.status().as_u16() == 404 {
        return Ok(UpdateStatus::UpToDate {
            latest: env!("CARGO_PKG_VERSION").into(),
        });
    }
    if !resp.status().is_success() {
        return Err(format!("GitHub HTTP {}", resp.status().as_u16()));
    }
    let body = resp.text().map_err(|_| "release read failed".to_string())?;
    let json: serde_json::Value =
        serde_json::from_str(&body).map_err(|_| "bad release JSON".to_string())?;
    let tag = json["tag_name"].as_str().unwrap_or_default();
    let latest = tag.trim_start_matches(['v', 'V']).to_string();
    if latest.is_empty() || !is_newer(&latest, env!("CARGO_PKG_VERSION")) {
        return Ok(UpdateStatus::UpToDate { latest });
    }
    let html_url = json["html_url"]
        .as_str()
        .unwrap_or("https://github.com")
        .to_string();
    let assets = json["assets"].as_array().cloned().unwrap_or_default();
    let setup = assets.iter().find(|a| {
        a["name"]
            .as_str()
            .is_some_and(|n| n.to_ascii_lowercase().ends_with(SETUP_SUFFIX))
    });
    let (Some(setup), true) = (setup, can_self_install()) else {
        return Ok(UpdateStatus::Available {
            version: latest,
            url: html_url,
        });
    };
    let name = setup["name"].as_str().unwrap_or("update-setup.exe").to_string();
    let url = setup["browser_download_url"]
        .as_str()
        .ok_or("asset has no download URL")?
        .to_string();
    let size = setup["size"].as_u64().unwrap_or(0);

    // Expected SHA-256: GitHub asset digest first, then the CI-published `<asset>.sha256` file.
    let mut expected = setup["digest"].as_str().and_then(normalize_sha);
    if expected.is_none()
        && let Some(sum_asset) = assets.iter().find(|a| {
            a["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(&format!("{name}.sha256")))
        })
        && let Some(sum_url) = sum_asset["browser_download_url"].as_str()
        && let Ok(r) = client.get(sum_url).timeout(Duration::from_secs(20)).send()
        && let Ok(body) = r.text()
    {
        expected = normalize_sha(&body);
    }

    std::fs::create_dir_all(updates_dir).map_err(|e| format!("updates folder: {e}"))?;
    let dest = updates_dir.join(&name);
    if dest.is_file() {
        let ok = match &expected {
            Some(want) => sha256_file(&dest).as_deref() == Some(want.as_str()),
            None => std::fs::metadata(&dest).is_ok_and(|m| size > 0 && m.len() == size),
        };
        if ok {
            return Ok(UpdateStatus::Ready {
                version: latest,
                path: dest,
            });
        }
        let _ = std::fs::remove_file(&dest);
    }

    let part = dest.with_extension("part");
    let mut resp = client
        .get(&url)
        .send()
        .map_err(|_| "download failed".to_string())?;
    if !resp.status().is_success() {
        return Err(format!("download HTTP {}", resp.status().as_u16()));
    }
    let total = resp.content_length().unwrap_or(size);
    let mut file = std::fs::File::create(&part).map_err(|e| format!("write update: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    loop {
        let n = resp
            .read(&mut buf)
            .map_err(|_| "download interrupted".to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|_| "disk write failed".to_string())?;
        hasher.update(&buf[..n]);
        done += n as u64;
        if last_emit.elapsed() >= Duration::from_millis(250) {
            set_status(UpdateStatus::Downloading {
                version: latest.clone(),
                done,
                total,
            });
            last_emit = Instant::now();
        }
    }
    file.flush().map_err(|_| "flush failed".to_string())?;
    drop(file);

    let got = hex_lower(&hasher.finalize());
    let verified = match &expected {
        Some(want) => got == *want,
        None => size == 0 || done == size,
    };
    if !verified {
        let _ = std::fs::remove_file(&part);
        return Err("checksum mismatch — update discarded".into());
    }
    std::fs::rename(&part, &dest).map_err(|e| format!("finalize update: {e}"))?;
    Ok(UpdateStatus::Ready {
        version: latest,
        path: dest,
    })
}

fn cleanup_stale_downloads(updates_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(updates_dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let stale = name.ends_with(".part")
            || name
                .split('-')
                .find(|s| s.starts_with('v') && s.len() > 1)
                .is_some_and(|v| !is_newer(v, env!("CARGO_PKG_VERSION")));
        if stale {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(windows)]
fn desktop_shortcut_exists() -> bool {
    let Ok(home) = std::env::var("USERPROFILE") else {
        return false;
    };
    let file = format!("{APP_NAME}.lnk");
    [
        PathBuf::from(&home).join("Desktop").join(&file),
        PathBuf::from(&home).join("OneDrive").join("Desktop").join(&file),
    ]
    .iter()
    .any(|p| p.is_file())
}

/// Seconds since the last keyboard/mouse input anywhere on this PC.
#[cfg(windows)]
pub fn system_idle_secs() -> u64 {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    unsafe {
        let mut lii = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut lii) == 0 {
            return 0;
        }
        (GetTickCount().wrapping_sub(lii.dwTime) / 1000) as u64
    }
}

#[cfg(not(windows))]
pub fn system_idle_secs() -> u64 {
    0
}

/// Launch the downloaded installer silently & detached. It closes this app, upgrades in place
/// (keeping the user's autostart / desktop-shortcut choices) and relaunches it in the tray.
#[cfg(windows)]
pub fn launch_silent_install(path: &Path, version: &str, autostart: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

    let mut tasks: Vec<&str> = Vec::new();
    if autostart {
        tasks.push("autostart");
    }
    if desktop_shortcut_exists() {
        tasks.push("desktopicon");
    }
    let tasks_arg = format!("/TASKS={}", tasks.join(","));
    let log_arg = format!(
        "/LOG={}",
        path.with_extension("install.log").to_string_lossy()
    );
    let args = [
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/SP-",
        "/RELAUNCH=1",
        tasks_arg.as_str(),
        log_arg.as_str(),
    ];
    let spawn = |flags: u32| {
        std::process::Command::new(path)
            .args(args)
            .creation_flags(flags)
            .spawn()
    };
    spawn(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| spawn(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP))
        .map_err(|e| format!("could not start installer: {e}"))?;
    set_status(UpdateStatus::Installing {
        version: version.to_string(),
    });
    Ok(())
}

#[cfg(not(windows))]
pub fn launch_silent_install(_path: &Path, _version: &str, _autostart: bool) -> Result<(), String> {
    Err("automatic install is Windows-only".into())
}

/// Call from the UI loop (any rate). When an update is ready and either the user asked for it
/// or (`auto` && app idle && user away for `IDLE_BEFORE_INSTALL_SECS`), launches the silent
/// installer and returns `Some(version)` — the caller must then quit promptly.
pub fn maybe_install(app_busy: bool, auto: bool, autostart: bool) -> Option<String> {
    let UpdateStatus::Ready { version, path } = status() else {
        return None;
    };
    let sh = shared();
    let forced = sh.install_now.load(Ordering::Acquire);
    if !forced && !(auto && !app_busy && system_idle_secs() >= IDLE_BEFORE_INSTALL_SECS) {
        return None;
    }
    {
        let mut last = sh.last_install_attempt.lock().ok()?;
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return None;
        }
        *last = Some(Instant::now());
    }
    sh.install_now.store(false, Ordering::Release);
    match launch_silent_install(&path, &version, autostart) {
        Ok(()) => Some(version),
        Err(e) => {
            set_status(UpdateStatus::Failed(e));
            None
        }
    }
}

/// Text for the tray-menu update entry.
pub fn tray_label() -> String {
    let st = status();
    match &st {
        UpdateStatus::Ready { version, .. } => format!("Restart & Update to v{version}"),
        UpdateStatus::Available { version, .. } => format!("Download v{version}…"),
        UpdateStatus::Checking | UpdateStatus::Downloading { .. } | UpdateStatus::Installing { .. } => {
            st.label()
        }
        _ => format!("Check for Updates · v{}", env!("CARGO_PKG_VERSION")),
    }
}

/// Click on the tray / Settings update entry: install if ready, open the release page if this
/// copy can't self-install, otherwise check right now.
pub fn on_update_clicked() {
    match status() {
        UpdateStatus::Ready { .. } => request_install_now(),
        UpdateStatus::Available { url, .. } => open_url(&url),
        _ => check_now(),
    }
}

pub fn open_url(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_tags_and_normalizes_digests() {
        assert!(is_newer("v0.8.1", "0.8.0"));
        assert!(is_newer("1.0.0", "0.9.12"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(!is_newer("v0.8.0", "0.8.0"));
        assert!(!is_newer("0.7.9", "0.8.0"));
        assert!(!is_newer("garbage", "0.1.0"));
        let hex = "a".repeat(64);
        assert_eq!(normalize_sha(&format!("sha256:{hex}")), Some(hex.clone()));
        assert_eq!(
            normalize_sha(&format!("{}  app-setup.exe\n", hex.to_uppercase())),
            Some(hex)
        );
        assert_eq!(normalize_sha("sha256:short"), None);
        assert!(UpdateStatus::NotChecked.label().contains(env!("CARGO_PKG_VERSION")));
    }
}
