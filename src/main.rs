//! WinGlide — Control up to three Windows laptops from one keyboard and mouse across
//! screen edges over LAN. Native single-binary Rust + GPUI Kit desktop application.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

// `println!`, `print!` and `eprintln!` that never panic when nobody reads the output: a shell does
// not wait for a GUI program, so the pipe it handed over may already be closed (see `cli_out`).
// Defined before the `mod` lines below so that every module can use them.
macro_rules! outln {
    ($($arg:tt)*) => {{
        let _ = $crate::cli_out::out_line(&format!($($arg)*));
    }};
}
macro_rules! out {
    ($($arg:tt)*) => {{
        let _ = $crate::cli_out::out_text(&format!($($arg)*));
    }};
}
macro_rules! errln {
    ($($arg:tt)*) => {{
        let _ = $crate::cli_out::err_line(&format!($($arg)*));
    }};
}

mod app_views;
mod audio_bridge;
mod audio_check;
mod cam_bridge;
mod cam_pacing;
mod canvas;
mod cli_out;
mod clipboard_sync;
mod config;
mod crypto;
mod direct_radio;
mod edge;
mod file_beam;
mod helpers_cleanup;
mod key_router;
mod log_stamp;
mod mesh;
mod mic_default;
mod overlay;
mod privacy;
mod protocol;
mod secure_input;
mod speaker_mute;
mod stream_health;
mod tray;
mod ui;
mod updater;
mod vb_pipes;
mod voice_dsp;
mod win_input;

// GPUI's `actions!` macro expands `gpui::`; alias `gpui_kit` as `gpui` just like `tez-app` & `voicebar`.
extern crate gpui_kit as gpui;

use crate::config::{AppConfig, INSTANCE_PORT, set_autostart};
use crate::direct_radio::DirectPathKind;
use crate::mesh::{MeshCommand, MeshHandle, MeshSnapshot};
use crate::overlay::GlowWindowState;
use crate::tray::{Tray, TrayAction, TrayMood};
use crate::win_input::{CaptureControl, Win32Driver, start_win32_capture_thread};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Page {
    #[default]
    Overview,
    Pair,
    Crossing,
    System,
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub id: u64,
    pub text: String,
    pub tone: ui::Tone,
    pub at: Instant,
}

pub struct AppState {
    pub snap: MeshSnapshot,
    pub page: Page,
    pub back: Vec<Page>,
    pub fwd: Vec<Page>,
    pub scroll: ScrollHandle,
    pub menu_open: Option<String>,
    pub device_menu_open: Option<String>,
    pub autostart: bool,
    pub dark_applied: Option<bool>,
    pub join_host: String,
    pub join_port: String,
    pub join_pin: String,
    pub name_draft: String,
    pub canvas_drag: Option<canvas::DragSession>,
    pub selected_peer: Option<String>,
    pub last_seen_rev: u64,
    pub toast: Option<Toast>,
    pub toast_seq: u64,
    pub update_label: String,
    pub helper_cleanup_rev: u64,
    pub confirm_uninstall_all_helpers: bool,
}
impl Global for AppState {}

pub struct MeshGlobal(pub MeshHandle);
impl Global for MeshGlobal {}

struct TrayGlobal(Option<Tray>);
impl Global for TrayGlobal {}

struct MainWindow(Option<AnyWindowHandle>);
impl Global for MainWindow {}

static SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);
static NAV_REQUEST: Mutex<Option<String>> = Mutex::new(None);

gpui_kit::actions!(
    winglide,
    [
        GoOverview,
        GoPair,
        GoCrossing,
        GoSystem,
        GoBack,
        GoForward,
        Dismiss,
        QuitApp
    ]
);

pub fn app(cx: &App) -> &AppState {
    cx.global::<AppState>()
}

pub fn send_cmd(cx: &App, cmd: MeshCommand) {
    let _ = cx.global::<MeshGlobal>().0.cmd_tx.send(cmd);
}

pub fn start_helper_uninstall(cx: &mut App, scope: helpers_cleanup::HelperScope) {
    let tx = cx.global::<MeshGlobal>().0.cmd_tx.clone();
    match helpers_cleanup::spawn_elevated_uninstall(scope, tx) {
        Ok(()) => {
            cx.global_mut::<AppState>().confirm_uninstall_all_helpers = false;
            notify(
                cx,
                ui::Tone::Info,
                format!("Approve the Windows admin prompt to uninstall {}", scope.label()),
            );
        }
        Err(e) => notify(cx, ui::Tone::Err, e),
    }
}

pub fn update_cfg(cx: &mut App, f: impl FnOnce(&mut AppConfig)) {
    let mut cfg = cx.global::<AppState>().snap.config.clone();
    f(&mut cfg);
    cx.global_mut::<AppState>().snap.config = cfg.clone();
    send_cmd(cx, MeshCommand::UpdateConfig(cfg));
    cx.refresh_windows();
}

pub fn notify(cx: &mut App, tone: ui::Tone, msg: impl Into<String>) {
    let s = cx.global_mut::<AppState>();
    s.toast_seq += 1;
    s.toast = Some(Toast {
        id: s.toast_seq,
        text: msg.into(),
        tone,
        at: Instant::now(),
    });
    cx.refresh_windows();
}

pub fn go(cx: &mut App, target: Page) {
    let s = cx.global_mut::<AppState>();
    if s.page != target {
        let prev = s.page;
        s.back.push(prev);
        s.fwd.clear();
        if s.back.len() > 32 {
            s.back.remove(0);
        }
        s.page = target;
    }
    s.menu_open = None;
    s.device_menu_open = None;
    if target == Page::System && !std::env::args().any(|a| a == "--demo-state") {
        helpers_cleanup::refresh_inventory_async();
    }
    cx.refresh_windows();
}

pub fn go_back(cx: &mut App) {
    let s = cx.global_mut::<AppState>();
    if let Some(prev) = s.back.pop() {
        let cur = s.page;
        s.fwd.push(cur);
        s.page = prev;
        s.menu_open = None;
        s.device_menu_open = None;
        cx.refresh_windows();
    }
}

pub fn go_forward(cx: &mut App) {
    let s = cx.global_mut::<AppState>();
    if let Some(next) = s.fwd.pop() {
        let cur = s.page;
        s.back.push(cur);
        s.page = next;
        s.menu_open = None;
        s.device_menu_open = None;
        cx.refresh_windows();
    }
}

pub fn set_theme(cx: &mut App, choice: String) {
    update_cfg(cx, |c| c.theme = choice);
    apply_theme(cx, true);
}

pub fn toggle_autostart(cx: &mut App) {
    let target = !cx.global::<AppState>().autostart;
    match set_autostart(target) {
        Ok(()) => {
            cx.global_mut::<AppState>().autostart = target;
            update_cfg(cx, move |c| c.start_at_login = target);
            notify(
                cx,
                ui::Tone::Ok,
                if target {
                    "Enabled Start at Windows Sign-In"
                } else {
                    "Disabled Start at Windows Sign-In"
                },
            );
        }
        Err(e) => notify(cx, ui::Tone::Err, e),
    }
}

pub fn apply_theme(cx: &mut App, force: bool) {
    let choice = app(cx).snap.config.theme.clone();
    let dark = match choice.as_str() {
        "dark" => true,
        "light" => false,
        _ => matches!(
            cx.window_appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    };
    if !force && app(cx).dark_applied == Some(dark) {
        return;
    }
    cx.global_mut::<AppState>().dark_applied = Some(dark);
    let p = if dark { ui::Pal::dark() } else { ui::Pal::light() };
    cx.set_global(ui::PalHolder(p));
    Theme::change(
        if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
    let th = cx.global_mut::<Theme>();
    th.font_family = ui::sans().into();
    th.mono_font_family = ui::MONO.into();
    th.font_size = px(ui::BODY);
    th.radius = px(7.);
    let c = &mut th.colors;
    c.background = p.bg;
    c.foreground = p.text;
    c.border = p.line2;
    c.input = p.line2;
    c.muted = p.surface2;
    c.muted_foreground = p.text3;
    c.primary = p.accent;
    c.primary_hover = p.accent_hi;
    c.primary_active = p.accent;
    c.primary_foreground = p.accent_fg;
    c.ring = p.accent_hi;
    c.popover = p.surface2;
    c.popover_foreground = p.text;
    c.caret = p.text;
    c.accent = p.surface2;
    c.accent_foreground = p.text;
    cx.refresh_windows();
}

fn bind_shortcuts(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-1", GoOverview, None),
        KeyBinding::new("ctrl-2", GoPair, None),
        KeyBinding::new("ctrl-3", GoCrossing, None),
        KeyBinding::new("ctrl-4", GoSystem, None),
        KeyBinding::new("ctrl-p", GoPair, None),
        KeyBinding::new("alt-left", GoBack, None),
        KeyBinding::new("alt-right", GoForward, None),
        KeyBinding::new("escape", Dismiss, None),
        KeyBinding::new("ctrl-q", QuitApp, None),
    ]);
    cx.on_action(|_: &GoOverview, cx| go(cx, Page::Overview));
    cx.on_action(|_: &GoPair, cx| go(cx, Page::Pair));
    cx.on_action(|_: &GoCrossing, cx| go(cx, Page::Crossing));
    cx.on_action(|_: &GoSystem, cx| go(cx, Page::System));
    cx.on_action(|_: &GoBack, cx| go_back(cx));
    cx.on_action(|_: &GoForward, cx| go_forward(cx));
    cx.on_action(|_: &Dismiss, cx| {
        let s = cx.global_mut::<AppState>();
        s.menu_open = None;
        s.device_menu_open = None;
        cx.refresh_windows();
    });
    cx.on_action(|_: &QuitApp, cx| {
        // Closing/quitting from the window always hides straight to the system tray (no prompt).
        hide_main_window(cx);
    });
}

struct MainView;

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        app_views::root(window, cx)
    }
}

pub fn show_main_window(cx: &mut App) {
    if let Some(h) = cx.global::<MainWindow>().0
        && h.update(cx, |_, win, _| win.activate_window()).is_ok()
    {
        return;
    }

    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1100.), px(740.)),
            cx,
        ))),
        window_min_size: Some(size(px(820.), px(560.))),
        titlebar: Some(TitlebarOptions {
            title: Some("WinGlide".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        app_id: Some("dev.winglide.app".into()),
        window_background: if ui::window_material() {
            WindowBackgroundAppearance::MicaBackdrop
        } else {
            WindowBackgroundAppearance::Opaque
        },
        ..Default::default()
    };

    match gpui_kit::open_window(opts, cx, |window, cx| {
        window.on_window_should_close(cx, |_win, cx| {
            // Always hide straight into the system tray without asking or exiting.
            cx.global_mut::<MainWindow>().0 = None;
            true
        });
        cx.new(|_| MainView)
    }) {
        Ok((h, _)) => {
            cx.global_mut::<MainWindow>().0 = Some(h);
            cx.activate(true);
        }
        Err(e) => errln!("winglide: failed to open window: {e}"),
    }
}

pub fn hide_main_window(cx: &mut App) {
    if let Some(h) = cx.global_mut::<MainWindow>().0.take() {
        cx.defer(move |cx| {
            let _ = h.update(cx, |_, win, _| win.remove_window());
        });
    }
}

fn handle_nav_command(cx: &mut App, cmd: &str) {
    let mut parts = cmd.trim().splitn(2, ':');
    let head = parts.next().unwrap_or("");
    let arg = parts.next().unwrap_or("");
    match head {
        "overview" | "home" => go(cx, Page::Overview),
        "pair" => go(cx, Page::Pair),
        "crossing" => go(cx, Page::Crossing),
        "system" => go(cx, Page::System),
        "theme" if !arg.is_empty() => set_theme(cx, arg.to_string()),
        "quit" => {
            send_cmd(cx, MeshCommand::Shutdown);
            cx.quit();
        }
        _ => {}
    }
}

fn start_ui_loop(cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut tick = 0u64;
        loop {
            let _ = cx.update(|cx| {
                if SHOW_REQUESTED.swap(false, Ordering::SeqCst) {
                    show_main_window(cx);
                }
                if let Some(target) = NAV_REQUEST.lock().ok().and_then(|mut g| g.take()) {
                    handle_nav_command(cx, &target);
                }

                // Drain tray actions
                let actions = cx
                    .global::<TrayGlobal>()
                    .0
                    .as_ref()
                    .map(|t| t.poll())
                    .unwrap_or_default();
                for act in actions {
                    match act {
                        TrayAction::OpenWindow => show_main_window(cx),
                        TrayAction::BringHome => send_cmd(cx, MeshCommand::BringInputHome),
                        TrayAction::PairLaptop => {
                            show_main_window(cx);
                            go(cx, Page::Pair);
                        }
                        TrayAction::TogglePause => {
                            let next = !app(cx).snap.config.paused;
                            send_cmd(cx, MeshCommand::SetPaused(next));
                        }
                        TrayAction::SendToPeer(pid) => send_cmd(cx, MeshCommand::SendInputTo(pid)),
                        TrayAction::OpenLatestReceived => {
                            if let Some(rx) = app(cx)
                                .snap
                                .recent_transfers
                                .iter()
                                .find(|t| !t.sent_by_me)
                            {
                                config::reveal_in_explorer(&rx.primary_path);
                            }
                        }
                        TrayAction::ToggleAutostart => toggle_autostart(cx),
                        TrayAction::OpenDataFolder => config::open_folder(&config::data_dir()),
                        TrayAction::UpdateClicked => updater::on_update_clicked(),
                        TrayAction::Quit => {
                            send_cmd(cx, MeshCommand::Shutdown);
                            cx.quit();
                        }
                    }
                }

                // Pull fresh MeshSnapshot (in `--demo-state`, preserve synthetic demo telemetry)
                let demo = std::env::args().any(|a| a == "--demo-state");
                let latest = if demo {
                    None
                } else {
                    cx.global::<MeshGlobal>()
                        .0
                        .snapshot
                        .read()
                        .ok()
                        .map(|s| s.clone())
                };
                if let Some(snap) = latest {
                    let glow = snap.active_glow.clone();
                    let portal = snap.edge_drop_portal.clone();
                    let ghost = snap.live_drag_ghost.clone();
                    let accent = snap.config.glow_accent;
                    overlay::sync_glow_overlay(cx, glow.as_ref(), accent);
                    overlay::sync_drop_portal_overlay(cx, portal.as_ref());
                    overlay::sync_live_drag_ghost_overlay(cx, ghost.as_ref());
                    overlay::tick_identify_displays(cx);

                    let mood = if snap.config.paused {
                        TrayMood::Idle
                    } else if snap.driving_peer.is_some() {
                        TrayMood::Driving
                    } else if snap.driven_by_peer.is_some() {
                        TrayMood::Driven
                    } else if snap
                        .peer_status
                        .values()
                        .any(|s| s.connected_out || s.connected_in)
                    {
                        TrayMood::Ready
                    } else {
                        TrayMood::Idle
                    };

                    let tip = if snap.config.paused {
                        "WinGlide · Crossing Paused".to_string()
                    } else if let Some(pid) = &snap.driving_peer {
                        let n = snap
                            .config
                            .peers
                            .iter()
                            .find(|p| &p.id == pid)
                            .map(|p| p.display_name())
                            .unwrap_or("Remote Laptop");
                        format!("WinGlide · Controlling {n}")
                    } else if let Some(pid) = &snap.driven_by_peer {
                        let n = snap
                            .config
                            .peers
                            .iter()
                            .find(|p| &p.id == pid)
                            .map(|p| p.display_name())
                            .unwrap_or("Remote Laptop");
                        format!("WinGlide · Controlled by {n}")
                    } else {
                        let c = snap
                            .peer_status
                            .values()
                            .filter(|s| s.connected_out)
                            .count();
                        format!("WinGlide · {c} laptop{} connected", if c == 1 { "" } else { "s" })
                    };

                    let peer_menu_rows: Vec<(String, String, bool)> = snap
                        .config
                        .peers
                        .iter()
                        .map(|p| {
                            let ok = snap
                                .peer_status
                                .get(&p.id)
                                .is_some_and(|s| s.connected_out && s.accepts_input);
                            (p.id.clone(), p.display_name().to_string(), ok)
                        })
                        .collect();

                    let paused = snap.config.paused;
                    let autostart = app(cx).autostart;
                    let latest_rx_title = snap
                        .recent_transfers
                        .iter()
                        .find(|t| !t.sent_by_me)
                        .map(|t| t.title.clone());
                    // Say so in the tray whenever this laptop's mic or webcam is being sent.
                    let live_tip = privacy::live_tip(snap.mic_tx_active, snap.cam_tx_active);
                    let tip = match live_tip {
                        Some(line) => format!("{tip}\n{line}"),
                        None => tip,
                    };
                    if let Some(tray) = cx.global_mut::<TrayGlobal>().0.as_mut() {
                        tray.sync(
                            mood,
                            &tip,
                            paused,
                            autostart,
                            latest_rx_title.as_deref(),
                            &peer_menu_rows,
                            live_tip.is_some(),
                        );
                    }

                    let changed = snap.revision != app(cx).last_seen_rev;
                    if changed {
                        let rev = snap.revision;
                        let st = cx.global_mut::<AppState>();
                        st.last_seen_rev = rev;
                        st.snap = snap;
                        cx.refresh_windows();
                    }
                }

                // Expire toast cleanly without redundant idle redraws
                if let Some(t) = &app(cx).toast {
                    let keep = if t.tone == ui::Tone::Err { 7 } else { 4 };
                    if t.at.elapsed() > Duration::from_secs(keep) {
                        cx.global_mut::<AppState>().toast = None;
                        cx.refresh_windows();
                    }
                }

                if tick % 20 == 0 {
                    apply_theme(cx, false);
                }

                if tick == 0 && !std::env::args().any(|a| a == "--demo-state") {
                    helpers_cleanup::refresh_inventory_async();
                }

                // Sync background helper-cleanup probes & uninstall completion back into GPUI.
                let hrev = helpers_cleanup::revision();
                if hrev != app(cx).helper_cleanup_rev {
                    cx.global_mut::<AppState>().helper_cleanup_rev = hrev;
                    if helpers_cleanup::take_needs_inventory_sync() {
                        cx.global_mut::<AppState>().confirm_uninstall_all_helpers = false;
                        send_cmd(cx, MeshCommand::RefreshAudioInventory);
                        send_cmd(cx, MeshCommand::RefreshCameraInventory);
                    }
                    if let Some((tone, msg)) = helpers_cleanup::take_pending_toast() {
                        notify(cx, tone, msg);
                    }
                    cx.refresh_windows();
                }

                // Automatic GitHub updates: refresh status text and install silently when idle.
                if tick % 12 == 0 && !std::env::args().any(|a| a == "--demo-state") {
                    let lbl = updater::status().label();
                    if lbl != app(cx).update_label {
                        cx.global_mut::<AppState>().update_label = lbl;
                        cx.refresh_windows();
                    }
                    let tray_lbl = updater::tray_label();
                    if let Some(tray) = cx.global_mut::<TrayGlobal>().0.as_mut() {
                        tray.sync_update(&tray_lbl);
                    }
                    let s = &app(cx).snap;
                    let busy = s.driving_peer.is_some()
                        || s.driven_by_peer.is_some()
                        || s.active_beam.is_some()
                        || s.live_drag_ghost.is_some()
                        || s.cam_tx_active
                        || s.cam_rx_active
                        || s.speaker_tx_active
                        || s.speaker_rx_active;
                    let auto = s.config.auto_update;
                    let autostart = app(cx).autostart;
                    if let Some(v) = updater::maybe_install(busy, auto, autostart) {
                        notify(cx, ui::Tone::Info, format!("Updating WinGlide to v{v}…"));
                        send_cmd(cx, MeshCommand::Shutdown);
                        cx.quit();
                    }
                }
            });

            // Flush queued Win32 popup HWND styling/positioning AFTER `cx.update` drops its
            // `AppCell` borrow so synchronous `SetWindowPos` callbacks can never cause `BorrowMutError`.
            win_input::flush_pending_popup_hwnds();

            cx.background_executor().timer(Duration::from_millis(80)).await;
            tick += 1;
        }
    })
    .detach();
}

fn install_panic_logger() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(|s| s.as_str()))
            .unwrap_or("panic");
        let line = crash_log_line(&thread, &loc, msg);
        let dir = config::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        for name in ["winglide.log", "winglide-crash.log"] {
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join(name))
            {
                let _ = f.write_all(line.as_bytes());
            }
        }
        default_hook(info);
    }));
}

/// The line the panic logger appends to winglide.log and winglide-crash.log, stamped like every
/// other line of winglide.log: local date, time and UTC offset. Until 16 Dec 2026 (v0.10.15) it
/// carried a bare UTC clock time, so a crash read in India looked 5 h 30 min older than it was.
fn crash_log_line(thread: &str, loc: &str, msg: &str) -> String {
    let (_, disk_stamp) = config::log_stamps();
    format!("{disk_stamp} CRASH PANIC on thread '{thread}' at {loc}: {msg}\n")
}

fn cli_flag_value(args: &[String], prefix: &str) -> Option<String> {
    args.iter()
        .find_map(|a| a.strip_prefix(prefix))
        .map(|v| v.trim_matches('"').trim().to_string())
        .filter(|v| !v.is_empty())
}

fn parse_helper_uninstall_cli(args: &[String]) -> Option<helpers_cleanup::HelperScope> {
    if let Some(raw) = cli_flag_value(args, "--uninstall-helpers=") {
        return helpers_cleanup::HelperScope::from_cli_arg(&raw);
    }
    if args.iter().any(|a| a == "--uninstall-all-helpers") {
        return Some(helpers_cleanup::HelperScope::all());
    }
    if args.iter().any(|a| a == "--uninstall-virtual-mic") {
        return Some(helpers_cleanup::HelperScope::virtual_mic());
    }
    if args.iter().any(|a| a == "--uninstall-virtual-cam") {
        return Some(helpers_cleanup::HelperScope::virtual_cam());
    }
    if args.iter().any(|a| a == "--uninstall-firewall-rules") {
        return Some(helpers_cleanup::HelperScope::firewall_rules());
    }
    None
}

fn main() {
    install_panic_logger();
    win_input::enable_per_monitor_dpi_awareness();
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        outln!("winglide {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    // Admin Input Helper: SYSTEM service + per-session agent that reach UAC prompts, the lock
    // screen and admin windows (see `secure_input`). None of these start the GUI or the mesh.
    if args.iter().any(|a| a == "--input-service") {
        std::process::exit(secure_input::run_service());
    }
    if args.iter().any(|a| a == "--input-agent") {
        std::process::exit(secure_input::run_agent());
    }
    for (flag, action) in [
        (
            "--install-input-helper",
            secure_input::install_helper as fn() -> Result<String, String>,
        ),
        ("--uninstall-input-helper", secure_input::uninstall_helper),
    ] {
        if args.iter().any(|a| a == flag) {
            match action() {
                Ok(msg) => {
                    outln!("{msg}");
                    std::process::exit(0);
                }
                Err(e) => {
                    errln!("{e}");
                    secure_input::app_log(format!("{flag} failed: {e}"));
                    std::process::exit(1);
                }
            }
        }
    }
    if let Some(scope) = parse_helper_uninstall_cli(&args) {
        let report_file = cli_flag_value(&args, "--report-file=").map(std::path::PathBuf::from);
        let log_file = cli_flag_value(&args, "--log-file=").map(std::path::PathBuf::from);
        let vbcable_temp = cli_flag_value(&args, "--vbcable-temp=").map(std::path::PathBuf::from);
        match helpers_cleanup::run_elevated_uninstall(
            scope,
            report_file.as_deref(),
            log_file.as_deref(),
            vbcable_temp.as_deref(),
        ) {
            Ok(report) => {
                outln!("{}", report.summary_line());
                std::process::exit(if report.ok { 0 } else { 1 });
            }
            Err(e) => {
                errln!("{e}");
                secure_input::app_log(format!("helper uninstall failed: {e}"));
                std::process::exit(1);
            }
        }
    }
    if let Some(probe) = args.iter().find(|a| a.starts_with("--input-helper-probe")) {
        let secs = probe
            .strip_prefix("--input-helper-probe=")
            .and_then(|s| s.parse().ok())
            .unwrap_or(20);
        let escape = args.iter().any(|a| a == "--escape");
        std::process::exit(secure_input::run_probe(secs, escape));
    }
    let ipc_port: u16 = args
        .iter()
        .find_map(|a| a.strip_prefix("--ipc-port="))
        .and_then(|s| s.parse().ok())
        .unwrap_or(INSTANCE_PORT);
    if args.iter().any(|a| a == "--diag") {
        run_cli_diagnostics(ipc_port);
        return;
    }
    if args.iter().any(|a| a == "--cam-probe" || a == "--cam-probe=capture") {
        let capture = args.iter().any(|a| a == "--cam-probe=capture");
        let inv = cam_bridge::enumerate_cameras();
        outln!(
            "Cameras: {} | vcam_registered={} | vcam_dll_available={}",
            inv.devices.len(),
            inv.vcam_registered,
            inv.vcam_dll_available
        );
        for (i, d) in inv.devices.iter().enumerate() {
            outln!("  [{i}] {} ({})", d.friendly_name, d.symbolic_link);
        }
        if capture {
            let count = Arc::new(std::sync::atomic::AtomicU32::new(0));
            let c2 = Arc::clone(&count);
            let last_info = Arc::new(Mutex::new(String::new()));
            let li2 = Arc::clone(&last_info);
            match cam_bridge::CamCaptureStream::start("default", move |seq, w, h, jpeg| {
                let mut nv12 = vec![0u8; cam_bridge::NV12_BYTES];
                let ok = cam_bridge::decode_jpeg_to_nv12(&jpeg, &mut nv12);
                c2.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut g) = li2.lock() {
                    *g = format!("seq={seq} {w}x{h} jpeg={}B nv12_ok={ok}", jpeg.len());
                }
            }) {
                Ok(stream) => {
                    outln!("Opened '{}' — capturing briefly…", stream.device_name);
                    let start = Instant::now();
                    while start.elapsed() < Duration::from_secs(3)
                        && count.load(Ordering::Relaxed) < 5
                    {
                        std::thread::sleep(Duration::from_millis(60));
                    }
                    let got = count.load(Ordering::Relaxed);
                    let info = last_info.lock().map(|g| g.clone()).unwrap_or_default();
                    drop(stream);
                    outln!("Captured {got} frame(s) and closed camera cleanly: {info}");
                }
                Err(e) => errln!("Capture failed: {e}"),
            }
        }
        return;
    }
    if args.iter().any(|a| a == "--speaker-probe") {
        let inv = audio_bridge::probe_audio_inventory();
        outln!(
            "Physical Speakers ({}): default='{}'",
            inv.physical_speakers.len(),
            inv.default_speaker_name
        );
        for (i, d) in inv.physical_speakers.iter().enumerate() {
            outln!("  [{i}] {d}");
        }
        let packets = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let p2 = Arc::clone(&packets);
        let max_peak = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let pk2 = Arc::clone(&max_peak);
        match audio_bridge::SpeakerLoopbackStream::start(true, move |_sr, _ch, _seq, pcm| {
            p2.fetch_add(1, Ordering::Relaxed);
            let peak = pcm
                .iter()
                .map(|&s| (s as i32).unsigned_abs())
                .max()
                .unwrap_or(0);
            pk2.fetch_max(peak, Ordering::Relaxed);
        }) {
            Ok(stream) => {
                std::thread::sleep(Duration::from_millis(750));
                let muted = stream.local_muted.load(Ordering::Relaxed);
                let mode = stream.capture_mode.clone();
                drop(stream);
                outln!(
                    "Loopback OK ({mode}) | local_muted_while_active={muted} | packets={} | max_peak={} | unmuted cleanly on drop",
                    packets.load(Ordering::Relaxed),
                    max_peak.load(Ordering::Relaxed)
                );
            }
            Err(e) => errln!("Loopback failed: {e}"),
        }
        match audio_bridge::SpeakerPlayoutStream::start("default", 100) {
            Ok(p) => {
                outln!("Playout OK on '{}'", p.sink_name);
                drop(p);
            }
            Err(e) => errln!("Playout failed: {e}"),
        }
        return;
    }
    if args.iter().any(|a| a == "--reload") {
        use std::io::{Read, Write};
        if let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", ipc_port)) {
            let _ = c.write_all(ipc_command("reload-all").as_bytes());
            let mut resp = String::new();
            let _ = c.read_to_string(&mut resp);
            outln!("{resp}");
        } else {
            config::spawn_self_restart(true);
            outln!("Started WinGlide.");
        }
        return;
    }
    if let Some(ipc_cmd) = args.iter().find_map(|a| a.strip_prefix("--ipc=")) {
        use std::io::{Read, Write};
        if let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", ipc_port)) {
            let _ = c.set_read_timeout(Some(Duration::from_secs(3)));
            let _ = c.write_all(ipc_command(ipc_cmd).as_bytes());
            let mut resp = String::new();
            let _ = c.read_to_string(&mut resp);
            out!("{resp}");
        } else {
            errln!("winglide is not running on 127.0.0.1:{ipc_port}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(mode_arg) = args.iter().find_map(|a| a.strip_prefix("--pull-mic=")) {
        use std::io::{Read, Write};
        if let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", ipc_port)) {
            let _ = c.write_all(ipc_command(&format!("pull-mic {mode_arg}")).as_bytes());
            let mut resp = String::new();
            let _ = c.read_to_string(&mut resp);
            outln!("{resp}");
        } else {
            errln!("winglide is not running on 127.0.0.1:{ipc_port}");
        }
        return;
    }

    // Single-instance local lock (with 3s port-release retry when `--restarting`!)
    let restarting = args.iter().any(|a| a == "--restarting");
    let instance_listener = {
        let max_tries = if restarting { 25 } else { 1 };
        let mut bound = None;
        for attempt in 0..max_tries {
            match std::net::TcpListener::bind(("127.0.0.1", ipc_port)) {
                Ok(l) => {
                    bound = Some(l);
                    break;
                }
                Err(_) if attempt + 1 < max_tries => {
                    std::thread::sleep(Duration::from_millis(120));
                }
                Err(_) => break,
            }
        }
        match bound {
            Some(l) => l,
            None => {
                if !args.iter().any(|a| a == "--background") {
                    let _ = std::net::TcpStream::connect(("127.0.0.1", ipc_port));
                }
                return;
            }
        }
    };

    let background = args.iter().any(|a| a == "--background");
    let demo_mode = args.iter().any(|a| a == "--demo-state");
    let cfg = if demo_mode {
        build_demo_config()
    } else {
        AppConfig::load()
    };
    let capture_ctl = Arc::new(CaptureControl::default());
    let (cap_tx, cap_rx) = mpsc::channel();
    if !demo_mode
        && let Err(e) = start_win32_capture_thread(Arc::clone(&capture_ctl), cap_tx)
    {
        errln!("winglide warning: {e}");
    }

    let settings_path = if demo_mode {
        std::env::temp_dir().join("winglide-demo-settings.json")
    } else {
        config::settings_file_path()
    };

    let driver: Arc<dyn crate::win_input::InputDriver> = if demo_mode {
        Arc::new(crate::win_input::VirtualDriver::new(
            vec![
                crate::edge::MonitorRect {
                    x: 0,
                    y: 0,
                    width: 2560,
                    height: 1440,
                },
                crate::edge::MonitorRect {
                    x: 2560,
                    y: 180,
                    width: 1920,
                    height: 1080,
                },
            ],
            (1280, 720),
        ))
    } else {
        // Prefer the Admin Input Helper when it is installed, so a driving laptop's input
        // reaches UAC prompts, the lock screen and admin windows; otherwise inject directly.
        Arc::new(secure_input::RoutedDriver::new(
            Arc::new(Win32Driver::new()),
            secure_input::PipeLink::start(),
        ))
    };
    let mesh = mesh::start_mesh(
        cfg.clone(),
        settings_path,
        driver,
        cap_rx,
        Arc::clone(&capture_ctl),
        !demo_mode,
    )
    .unwrap_or_else(|_| {
        // Fallback to OS-assigned port if 24840 is temporarily occupied
        let mut alt = cfg.clone();
        alt.listen_port = 0;
        let (_, dummy_rx) = mpsc::channel();
        mesh::start_mesh(
            alt,
            config::settings_file_path(),
            Arc::new(Win32Driver::new()),
            dummy_rx,
            capture_ctl,
            false,
        )
        .expect("Failed to initialize WinGlide mesh runtime")
    });

    if demo_mode {
        populate_demo_snapshot(&mesh);
    }

    // Spawn local IPC control & live `--diag` inspection server on 127.0.0.1:24849
    {
        let snap_ipc = Arc::clone(&mesh.snapshot);
        let cmd_ipc = mesh.cmd_tx.clone();
        // A fresh token each run, readable by this user only: commands that change state or read
        // logs must carry it, so other programs cannot drive WinGlide through this port (privacy).
        let ipc_token: String = crypto::random_bytes::<16>()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let _ = std::fs::write(ipc_token_path(), &ipc_token);
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for mut conn in instance_listener.incoming().flatten() {
                let _ = conn.set_read_timeout(Some(Duration::from_millis(180)));
                let mut buf = [0u8; 256];
                let n = conn.read(&mut buf).unwrap_or(0);
                let msg = String::from_utf8_lossy(&buf[..n]).to_string();
                let Some(trimmed) = privacy::authorize(&msg, &ipc_token) else {
                    let _ = conn.write_all(b"error: missing or wrong control token\n");
                    continue;
                };
                if trimmed == "diag" {
                    let body = format_live_diag(&snap_ipc);
                    let _ = conn.write_all(body.as_bytes());
                } else if trimmed == "reload" {
                    let _ = conn.write_all(b"ok: reloading this laptop\n");
                    let _ = cmd_ipc.send(MeshCommand::RestartSelf);
                } else if trimmed == "reload-all" {
                    let _ = conn.write_all(b"ok: reloading all connected laptops\n");
                    let _ = cmd_ipc.send(MeshCommand::ReloadAll);
                } else if trimmed == "push-update" {
                    let _ = cmd_ipc.send(MeshCommand::PushUpdateToPeer(String::new()));
                    let _ = conn.write_all(b"ok: syncing binary to peer\n");
                } else if let Some(mode_s) = trimmed.strip_prefix("send-mic ") {
                    let mode = config::MicShareMode::from_str_lossy(mode_s.trim());
                    let _ = cmd_ipc.send(MeshCommand::SetLocalMicMode(mode));
                    let _ = conn.write_all(b"ok: updated local mic share mode\n");
                } else if let Some(act) = trimmed.strip_prefix("local-action ") {
                    let action = act.trim().to_string();
                    let _ = cmd_ipc.send(MeshCommand::RunLocalAudioAction(action.clone()));
                    let _ = conn.write_all(format!("ok: started local audio action '{action}'\n").as_bytes());
                } else if let Some(act) = trimmed.strip_prefix("peer-action ") {
                    let action = act.trim().to_string();
                    let _ = cmd_ipc.send(MeshCommand::SendRemoteAudioAction {
                        peer_id: String::new(),
                        action: action.clone(),
                    });
                    let _ = conn.write_all(format!("ok: sent remote audio action '{action}'\n").as_bytes());
                } else if let Some(mode_s) = trimmed.strip_prefix("pull-mic ") {
                    let mode = config::MicShareMode::from_str_lossy(mode_s.trim());
                    let _ = cmd_ipc.send(MeshCommand::RequestRemoteMic {
                        peer_id: String::new(),
                        mode,
                    });
                    let _ = conn.write_all(b"ok: requested remote mic\n");
                } else if let Some(arg) = trimmed.strip_prefix("pull-cam ") {
                    let enable = matches!(arg.trim(), "on" | "1" | "true" | "enable");
                    let _ = cmd_ipc.send(MeshCommand::RequestRemoteCam {
                        peer_id: String::new(),
                        enable,
                    });
                    let _ = conn.write_all(b"ok: updated remote camera request\n");
                } else if let Some(arg) = trimmed.strip_prefix("offer-cam ") {
                    let enable = matches!(arg.trim(), "on" | "1" | "true" | "enable");
                    let _ = cmd_ipc.send(MeshCommand::OfferLocalCam {
                        peer_id: String::new(),
                        enable,
                    });
                    let _ = conn.write_all(b"ok: updated local camera offer\n");
                } else if let Some(arg) = trimmed.strip_prefix("use-speaker ") {
                    let enable = matches!(arg.trim(), "on" | "1" | "true" | "enable");
                    let _ = cmd_ipc.send(MeshCommand::UseRemoteSpeaker {
                        peer_id: String::new(),
                        enable,
                    });
                    let _ = conn.write_all(b"ok: updated remote speaker stream\n");
                } else if let Some(arg) = trimmed.strip_prefix("share-speaker ") {
                    let enable = matches!(arg.trim(), "on" | "1" | "true" | "enable");
                    let _ = cmd_ipc.send(MeshCommand::ShareLocalSpeaker {
                        peer_id: String::new(),
                        enable,
                    });
                    let _ = conn.write_all(b"ok: updated local speaker share\n");
                } else if let Some(target) = trimmed.strip_prefix("go ") {
                    if let Ok(mut g) = NAV_REQUEST.lock() {
                        *g = Some(target.to_string());
                    }
                } else {
                    SHOW_REQUESTED.store(true, Ordering::SeqCst);
                }
            }
        });
    }

    let initial_snap = mesh.snapshot.read().unwrap().clone();
    let mesh_stopped = Arc::clone(&mesh.stopped);
    let autostart = if demo_mode {
        true
    } else {
        config::sync_autostart_on_boot(&initial_snap.config)
    };
    if !demo_mode {
        updater::start(initial_snap.config.auto_update, config::data_dir());
    }

    application()
        .with_quit_mode(QuitMode::Explicit)
        .with_assets(assets::AllAssets)
        .run(move |cx| {
        init(cx);
        let _ = cx.text_system().add_fonts(vec![
            Cow::Borrowed(include_bytes!("../assets/fonts/Inter-400.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/Inter-500.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/Inter-600.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/Inter-700.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-400.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-500.ttf").as_slice()),
        ]);
        cx.set_quit_mode(QuitMode::Explicit);

        let tray = Tray::new(initial_snap.config.paused, autostart);
        let default_port = initial_snap.bound_port.to_string();
        let name_draft = initial_snap.config.machine_name.clone();

        cx.set_global(AppState {
            snap: initial_snap,
            page: Page::Overview,
            back: Vec::new(),
            fwd: Vec::new(),
            scroll: ScrollHandle::new(),
            menu_open: None,
            device_menu_open: None,
            autostart,
            dark_applied: None,
            join_host: String::new(),
            join_port: default_port,
            join_pin: String::new(),
            name_draft,
            canvas_drag: None,
            selected_peer: None,
            last_seen_rev: 0,
            toast: None,
            toast_seq: 0,
            update_label: updater::status().label(),
            helper_cleanup_rev: helpers_cleanup::revision(),
            confirm_uninstall_all_helpers: false,
        });
        cx.set_global(GlowWindowState {
            handle: None,
            current: None,
            pressure: 0.0,
            flash: false,
            accent: cfg.glow_accent,
        });
        cx.set_global(overlay::IdentifyState {
            handles: Vec::new(),
            hide_at: None,
        });
        cx.set_global(overlay::DropPortalState {
            handle: None,
            geom: None,
            peer_id: String::new(),
            peer_name: String::new(),
            dest_label: "Desktop".into(),
        });
        cx.set_global(overlay::LiveDragGhostState {
            handle: None,
            transfer_id: 0,
            from_name: String::new(),
            title: String::new(),
            file_count: 0,
            total_bytes: 0,
            done_bytes: 0,
            is_folder: true,
            target_label: "Desktop".into(),
            dropped_flash: false,
        });
        cx.set_global(MeshGlobal(mesh));
        cx.set_global(TrayGlobal(tray));
        cx.set_global(MainWindow(None));

        bind_shortcuts(cx);
        apply_theme(cx, true);
        start_ui_loop(cx);

        if !background {
            show_main_window(cx);
        }
    });

    // Quit sends `Shutdown` and returns at once: let the coordinator finish restoring the
    // default mic and releasing keys before the process ends.
    mesh::MeshHandle::wait_stopped(&mesh_stopped, Duration::from_secs(2));
}

fn build_demo_config() -> AppConfig {
    use crate::config::PeerEntry;
    use crate::edge::Side;
    let tok = crypto::b64_encode(&[7u8; 32]);
    AppConfig {
        machine_id: crypto::generate_machine_id(),
        machine_name: "Zephyrus-Center".into(),
        listen_port: 0,
        theme: "dark".into(),
        mic_share_mode: crate::config::MicShareMode::FollowCursor,
        cam_share_mode: crate::config::CamShareMode::OnDemand,
        peers: vec![
            PeerEntry {
                id: "peer-left-demo-0001".into(),
                name: "Surface-Laptop-Left".into(),
                label: String::new(),
                host: "192.168.1.24".into(),
                host_pinned: true,
                port: 24840,
                token: tok.clone(),
                side: Some(Side::Left),
                source_monitor: Some(0),
                side_set_at: 1,
                side_by: String::new(),
                send_enabled: true,
                allow_drive: true,
                paired_at: 1,
                hw_mac: String::new(),
                paired_with: vec!["peer-right-demo-0002".into()],
            },
            PeerEntry {
                id: "peer-right-demo-0002".into(),
                name: "ThinkPad-X1-Right".into(),
                label: String::new(),
                host: "192.168.1.38".into(),
                host_pinned: true,
                port: 24840,
                token: tok,
                side: Some(Side::Right),
                source_monitor: Some(1),
                side_set_at: 1,
                side_by: String::new(),
                send_enabled: true,
                allow_drive: true,
                paired_at: 1,
                hw_mac: String::new(),
                paired_with: vec!["peer-left-demo-0001".into()],
            },
        ],
        ..AppConfig::default()
    }
}

fn populate_demo_snapshot(mesh: &MeshHandle) {
    use crate::edge::MonitorRect;
    use crate::mesh::{NearbyLaptop, PairSessionView, PeerRuntimeStatus};
    let Ok(mut s) = mesh.snapshot.write() else {
        return;
    };
    s.lan_ip = "192.168.1.15".into();
    s.bound_port = 24840;
    s.fast_udp_port = 24841;
    s.ble_radio_active = true;
    s.wfd_radio_active = true;
    s.wfd_ssid = "DIRECT-WG-8A4F".into();
    s.peer_status.insert(
        "peer-left-demo-0001".into(),
        PeerRuntimeStatus {
            connected_out: true,
            connected_in: true,
            accepts_input: true,
            rtt_ms: Some(0.18),
            status_text: "Connected · Ready".into(),
            transport_badge: DirectPathKind::UsbCable.badge_label().into(),
            monitors: vec![
                MonitorRect {
                    x: 0,
                    y: 0,
                    width: 2560,
                    height: 1600,
                },
                MonitorRect {
                    x: -2560,
                    y: -120,
                    width: 2560,
                    height: 1440,
                },
            ],
            proto_caps: crate::protocol::PROTO_CAPS_V050,
            link_kind: DirectPathKind::UsbCable,
            link_ip: "169.254.41.7".into(),
            fast_kind: Some(DirectPathKind::UsbCable),
            live_paths: vec![
                (DirectPathKind::UsbCable, "169.254.41.7".into(), 0.18),
                (DirectPathKind::UdpLanVo, "192.168.1.24".into(), 3.9),
            ],
        },
    );
    s.peer_status.insert(
        "peer-right-demo-0002".into(),
        PeerRuntimeStatus {
            connected_out: true,
            connected_in: true,
            accepts_input: true,
            rtt_ms: Some(0.41),
            status_text: "Connected · Ready".into(),
            transport_badge: DirectPathKind::DirectWired.badge_label().into(),
            monitors: vec![
                MonitorRect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1200,
                },
                MonitorRect {
                    x: 1920,
                    y: -240,
                    width: 2560,
                    height: 1440,
                },
            ],
            proto_caps: crate::protocol::PROTO_CAPS_V050,
            link_kind: DirectPathKind::DirectWired,
            link_ip: "192.168.1.38".into(),
            fast_kind: Some(DirectPathKind::DirectWired),
            live_paths: vec![
                (DirectPathKind::DirectWired, "192.168.1.38".into(), 0.41),
                (DirectPathKind::WifiDirectP2p, "192.168.137.12".into(), 1.6),
            ],
        },
    );
    s.local_ifaces = vec![
        crate::direct_radio::LocalIface {
            ip: "169.254.12.90".into(),
            prefix: 16,
            tag: "usbc",
            name: "Ethernet 3".into(),
            desc: "USB4(TM) P2P Network Adapter".into(),
            speed_mbps: 20_000,
        },
        crate::direct_radio::LocalIface {
            ip: "192.168.1.15".into(),
            prefix: 24,
            tag: "wired",
            name: "Ethernet".into(),
            desc: "Realtek Gaming 2.5GbE Family Controller".into(),
            speed_mbps: 2_500,
        },
        crate::direct_radio::LocalIface {
            ip: "192.168.1.16".into(),
            prefix: 24,
            tag: "udp_lan",
            name: "Wi-Fi".into(),
            desc: "Intel(R) Wi-Fi 7 BE200 320MHz".into(),
            speed_mbps: 2_882,
        },
    ];
    s.active_pair_code = Some(PairSessionView {
        pin: "482910".into(),
        pair_id: String::new(),
        seconds_left: 54,
    });
    s.nearby = vec![NearbyLaptop {
        name: "Legion-Pro-Studio".into(),
        host: "192.168.1.51".into(),
        port: 24840,
        pair_id: Some("ready".into()),
        machine_id: None,
        last_seen_secs_ago: 1,
        via_ble: true,
        wfd_active: true,
        rssi_dbm: Some(-44),
    }];
    s.logs.clear();
    s.audio_inventory = crate::audio_bridge::AudioInventory {
        input_devices: vec![
            "Microphone (PD200X Podcast Microphone)".into(),
            "Microphone Array (Realtek Audio)".into(),
            "Headset Mic (Studio USB)".into(),
        ],
        output_devices: vec![
            "CABLE Input (VB-Audio Virtual Cable)".into(),
            "Speakers (Poly Sync 20-M)".into(),
            "Speakers (Realtek Audio)".into(),
        ],
        physical_speakers: vec![
            "Speakers (Poly Sync 20-M)".into(),
            "Speakers (Realtek Audio)".into(),
        ],
        default_speaker_id: Some("{0.0.0.00000000}.{demo-spk}".into()),
        default_speaker_name: "Speakers (Poly Sync 20-M)".into(),
        detected_virtual_cable: Some("CABLE Input (VB-Audio Virtual Cable)".into()),
        capture_endpoints: Vec::new(),
        default_mic_id: Some("{0.0.1.00000000}.{demo-mic}".into()),
        default_mic_roles: std::array::from_fn(|_| Some("{0.0.1.00000000}.{demo-mic}".into())),
        default_mic_name: "Microphone Array".into(),
        virtual_mic_capture_id: Some("{0.0.1.00000000}.{demo-vmic}".into()),
        virtual_mic_capture_name: Some("WinGlide Mic (Surface-Laptop-Left)".into()),
        virtual_mic_is_default: true,
    };
    s.recent_transfers
        .push_back(crate::file_beam::CompletedTransferView {
            transfer_id: 1,
            peer_name: "Surface-Laptop-Left".into(),
            title: "Q4-Design-Bundle".into(),
            file_count: 14,
            total_bytes: 18_450_000,
            is_folder: true,
            sent_by_me: false,
            is_app_update: false,
            primary_path: std::path::PathBuf::from(r"C:\Users\Demo\Desktop\Q4-Design-Bundle"),
        });
    s.mic_tx_active = true;
    s.mic_tx_device = "Microphone Array (Realtek Audio)".into();
    s.mic_tx_level = 64;
    s.camera_inventory = crate::cam_bridge::CameraInventory {
        devices: vec![
            crate::cam_bridge::CameraDevice {
                friendly_name: "Studio FHD Webcam".into(),
                symbolic_link: "demo-cam-0".into(),
            },
            crate::cam_bridge::CameraDevice {
                friendly_name: "Integrated HD Camera".into(),
                symbolic_link: "demo-cam-1".into(),
            },
        ],
        vcam_registered: true,
        vcam_dll_available: true,
    };
    s.cam_tx_active = false;
    s.cam_tx_device = "Studio FHD Webcam".into();
    s.cam_tx_fps_x10 = 0;
    s.speaker_rx_active = true;
    s.speaker_rx_sink = "Speakers (Poly Sync 20-M)".into();
    s.speaker_rx_level = 42;
    s.config.speaker_receive_from_peer = Some("peer-left-demo-0001".into());
    s.logs.push_back("[14:20:01] BLE Proximity Radar + Wi-Fi Direct GO (DIRECT-WG-8A4F) online".into());
    s.logs.push_back("[14:20:02] Fast-lane upgraded -> Wi-Fi Direct P2P (0.31 ms to Surface-Laptop-Left)".into());
    s.logs.push_back("[14:20:03] Control Panel default mic ready: WinGlide Mic (Surface-Laptop-Left)".into());
    s.logs.push_back("[14:20:04] Received folder 'Q4-Design-Bundle' (14 files · 17.6 MB) -> Desktop".into());
    s.logs.push_back("[14:20:05] Full 3-laptop mesh verified: Left <-> Center <-> Right".into());
    s.peer_diags.insert(
        "peer-left-demo-0001".into(),
        crate::protocol::PeerDiagReport {
            version: env!("CARGO_PKG_VERSION").into(),
            machine_name: "Surface-Laptop-Left".into(),
            mic_share_mode: "always_stream".into(),
            mic_tx_active: true,
            mic_tx_device: "Surface Studio Array".into(),
            mic_rx_active: false,
            mic_rx_sink: String::new(),
            default_mic_name: "WinGlide Mic (Zephyrus-Center)".into(),
            virtual_mic_name: Some("WinGlide Mic (Zephyrus-Center)".into()),
            virtual_mic_is_default: true,
            physical_mics: vec!["Surface Studio Array".into()],
            mic_input_source: "default".into(),
            physical_speakers: vec!["Speakers (Surface Audio)".into()],
            default_speaker_name: "Speakers (Surface Audio)".into(),
            speaker_output_target: "default".into(),
            speaker_rx_sink: String::new(),
            cameras: vec!["Surface Studio Front Camera".into()],
            cam_input_source: "default".into(),
            logs: vec![
                "[14:20:02] Connected to Zephyrus-Center (v0.5+ LiveDrag & MicDiag)".into(),
                "[14:20:03] Control Panel Default Mic active: WinGlide Mic (Zephyrus-Center)".into(),
            ],
            ..Default::default()
        },
    );
}

pub fn format_both_pcs_report(s: &MeshSnapshot) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "=== WinGlide v{} Live Diagnostics: {} ({}:{}) ===\n",
        env!("CARGO_PKG_VERSION"),
        s.config.machine_name,
        s.lan_ip,
        s.bound_port
    ));
    out.push_str(&format!(
        "Monitors: {:?}\nDriving: {:?} | DrivenBy: {:?} | Paused: {} | BallisticsCalib: {:.3}x (speed={:.2}x, dpi_sync={})\n",
        s.local_monitors,
        s.driving_peer,
        s.driven_by_peer,
        s.config.paused,
        s.pointer_calib_x1000 as f32 / 1000.0,
        s.config.pointer_speed,
        s.config.dpi_aware_pointer
    ));
    out.push_str(&format!(
        "Mic Config: share_mode={} | source={} | allow_remote={} | auto_default={} | target={}\n",
        s.config.mic_share_mode.as_str(),
        s.config.mic_input_source,
        s.config.allow_remote_mic,
        s.config.auto_default_remote_mic,
        s.config.mic_output_target
    ));
    out.push_str(&format!(
        "Mic Live: TX={} ({}, lvl={}) | RX={} ({}, vcable={}, lvl={})\n",
        s.mic_tx_active,
        s.mic_tx_device,
        s.mic_tx_level,
        s.mic_rx_active,
        s.mic_rx_sink,
        s.mic_rx_is_virtual_cable,
        s.mic_rx_level
    ));
    out.push_str(&format!(
        "Control Panel Audio: default_mic='{}' | virtual_mic={:?} (is_default={}) | vcable_playback={:?}\n",
        s.audio_inventory.default_mic_name,
        s.audio_inventory.virtual_mic_capture_name,
        s.audio_inventory.virtual_mic_is_default,
        s.audio_inventory.detected_virtual_cable
    ));
    if !s.local_self_test.is_empty() {
        out.push_str(&format!("Local Mic Self-Test: {}\n", s.local_self_test));
    }
    if !s.local_audio_diag.is_empty() {
        out.push_str("Local Audio Endpoints:\n");
        for ep in &s.local_audio_diag {
            out.push_str(&format!("  {ep}\n"));
        }
    }
    let cam_names: Vec<&str> = s
        .camera_inventory
        .devices
        .iter()
        .map(|d| d.friendly_name.as_str())
        .collect();
    out.push_str(&format!(
        "Camera Config: share_mode={} | source={} | allow_remote={} | receive_from={:?}\n",
        s.config.cam_share_mode.as_str(),
        s.config.cam_input_source,
        s.config.allow_remote_cam,
        s.config.cam_receive_from_peer
    ));
    out.push_str(&format!(
        "Camera Live: TX={} ({}, {:.1} fps) | VCam={} ('{}') | Demand={} | RX={} | DriverReg={} | DllFound={} | Devices={:?}{}\n",
        s.cam_tx_active,
        s.cam_tx_device,
        s.cam_tx_fps_x10 as f32 / 10.0,
        s.cam_vcam_active,
        s.cam_vcam_name,
        s.cam_rx_in_demand,
        s.cam_rx_active,
        s.camera_inventory.vcam_registered,
        s.camera_inventory.vcam_dll_available,
        cam_names,
        if s.cam_error.is_empty() {
            String::new()
        } else {
            format!(" | Error='{}'", s.cam_error)
        }
    ));
    out.push_str(&format!(
        "Speaker Config: share_mode={} | receive_from={:?} | target='{}' | mute_local={} | gain={}% | allow_remote={}\n",
        s.config.speaker_share_mode.as_str(),
        s.config.speaker_receive_from_peer,
        s.config.speaker_output_target,
        s.config.speaker_mute_local,
        s.config.speaker_rx_gain_pct,
        s.config.allow_remote_speaker
    ));
    out.push_str(&format!(
        "Speaker Live: TX={} ({}, muted={}, lvl={}) | RX={} ('{}', lvl={}) | Speakers={:?}{}\n",
        s.speaker_tx_active,
        s.speaker_tx_mode,
        s.speaker_tx_local_muted,
        s.speaker_tx_level,
        s.speaker_rx_active,
        s.speaker_rx_sink,
        s.speaker_rx_level,
        s.audio_inventory.physical_speakers,
        if s.speaker_error.is_empty() {
            String::new()
        } else {
            format!(" | Error='{}'", s.speaker_error)
        }
    ));
    out.push_str(&format!(
        "\n--- Network Paths (mode: {} | priority: USB-C > LAN > Wi-Fi Direct > Wi-Fi > BLE discovery) ---\n",
        s.config.transport_preference.label()
    ));
    out.push_str(&format!(
        "  Wi-Fi Direct: active={} | status='{}'\n",
        s.wfd_radio_active,
        if s.wfd_status.is_empty() { "idle" } else { &s.wfd_status }
    ));
    if s.local_ifaces.is_empty() {
        out.push_str("  (no active adapters detected)\n");
    }
    for i in &s.local_ifaces {
        out.push_str(&format!(
            "  * {:<9} {}/{} {} ({}) {} Mbps\n",
            i.kind().short_label(),
            i.ip,
            i.prefix,
            i.name,
            i.desc,
            i.speed_mbps
        ));
    }
    out.push_str("\n--- Paired Laptops & Links ---\n");
    for p in &s.config.peers {
        let st = s.peer_status.get(&p.id).cloned().unwrap_or_default();
        out.push_str(&format!(
            "  * {} ({}:{}) side={:?} mon={:?} | out={} in={} accepts={} rtt={:?}ms transport='{}' caps=0x{:x}\n",
            p.display_name(),
            p.host,
            p.port,
            p.side,
            p.source_monitor,
            st.connected_out,
            st.connected_in,
            st.accepts_input,
            st.rtt_ms,
            st.transport_badge,
            st.proto_caps
        ));
        if st.connected_out {
            out.push_str(&format!(
                "    link: {} ({}) | fast-lane: {}\n",
                st.link_kind.badge_label(),
                st.link_ip,
                st.fast_kind.map(|k| k.badge_label()).unwrap_or("TCP only")
            ));
        }
        for (k, ip, rtt) in &st.live_paths {
            out.push_str(&format!("    path: {:<12} {ip} {rtt:.2} ms\n", k.short_label()));
        }
        if !st.monitors.is_empty() {
            let mons: Vec<String> = st
                .monitors
                .iter()
                .enumerate()
                .map(|(i, m)| format!("D{} {}x{}@({},{})", i + 1, m.width, m.height, m.x, m.y))
                .collect();
            out.push_str(&format!("    screens: {}\n", mons.join(" | ")));
        }
        if let Some(d) = s.peer_diags.get(&p.id) {
            out.push_str(&format!(
                "    [Remote Diag v{}] mic_mode={} tx={}({}, lvl={}) rx={}({}, lvl={}) spk_tx={}(muted={}, lvl={}) spk_rx={}({}, lvl={}) default_mic='{}' virtual_mic={:?}(def={}) speakers={:?} mics={:?}\n",
                d.version,
                d.mic_share_mode,
                d.mic_tx_active,
                d.mic_tx_device,
                d.mic_tx_level,
                d.mic_rx_active,
                d.mic_rx_sink,
                d.mic_rx_level,
                d.speaker_tx_active,
                d.speaker_tx_local_muted,
                d.speaker_tx_level,
                d.speaker_rx_active,
                d.speaker_rx_sink,
                d.speaker_rx_level,
                d.default_mic_name,
                d.virtual_mic_name,
                d.virtual_mic_is_default,
                d.physical_speakers,
                d.physical_mics
            ));
            if !d.mic_tx_error.is_empty() || !d.speaker_error.is_empty() || !d.cam_error.is_empty()
            {
                out.push_str(&format!(
                    "      remote-errors: mic='{}' spk='{}' cam='{}'\n",
                    d.mic_tx_error, d.speaker_error, d.cam_error
                ));
            }
            if !d.last_self_test.is_empty() {
                out.push_str(&format!("      remote-selftest: {}\n", d.last_self_test));
            }
            for ep in &d.audio_diag {
                out.push_str(&format!("      remote-audio: {ep}\n"));
            }
            for l in d.logs.iter().rev().take(20).rev() {
                out.push_str(&format!("      remote-log: {l}\n"));
            }
        }
    }
    out.push_str("\n--- Local Activity Log ---\n");
    for l in &s.logs {
        out.push_str(&format!("  {l}\n"));
    }
    out
}

fn format_live_diag(snap_lock: &Arc< std::sync::RwLock<MeshSnapshot> >) -> String {
    let Ok(s) = snap_lock.read() else {
        return "error: snapshot lock poisoned\n".into();
    };
    format_both_pcs_report(&s)
}

/// This run's control-port token, in the user's own data folder.
fn ipc_token_path() -> std::path::PathBuf {
    config::data_dir().join("ipc.token")
}

/// A control-port command with the running instance's token in front.
fn ipc_command(cmd: &str) -> String {
    let token = std::fs::read_to_string(ipc_token_path()).unwrap_or_default();
    format!("{} {cmd}\n", token.trim())
}

fn run_cli_diagnostics(ipc_port: u16) {
    use std::io::{Read, Write};
    if let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", ipc_port)) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.write_all(ipc_command("diag").as_bytes());
        let mut resp = String::new();
        let _ = stream.read_to_string(&mut resp);
        if !resp.trim().is_empty() {
            out!("{resp}");
            return;
        }
    }
    outln!(
        "Live WinGlide v0.5.0+ IPC responder not answering on 127.0.0.1:{ipc_port} (older build or stopped)."
    );
    let log_file = config::data_dir().join("winglide.log");
    if let Ok(txt) = std::fs::read_to_string(&log_file) {
        outln!("--- Disk Log ({}) ---\n{txt}", log_file.display());
    }
}

#[cfg(test)]
mod crash_log_tests {
    /// `2026-12-16 12:43:48 +05:30`: digits where the pattern has `d`, a sign where it has `s`.
    fn is_disk_stamp(s: &str) -> bool {
        const PATTERN: &str = "dddd-dd-dd dd:dd:dd sdd:dd";
        s.len() == PATTERN.len()
            && s.chars().zip(PATTERN.chars()).all(|(c, p)| match p {
                'd' => c.is_ascii_digit(),
                's' => c == '+' || c == '-',
                _ => c == p,
            })
    }

    #[test]
    fn a_crash_line_has_the_local_date_and_zone_like_every_other_log_line() {
        let line = super::crash_log_line("main", r"src\main.rs:703:9", "failed printing to stdout");
        let stamp = line
            .strip_prefix('[')
            .and_then(|rest| rest.split_once(']'))
            .map(|(stamp, _)| stamp)
            .unwrap_or("");
        assert!(is_disk_stamp(stamp), "the crash line's stamp is not dated and zoned: {line}");
        // The same zone as the stamp on every other line of winglide.log.
        let (_, disk) = crate::config::log_stamps();
        assert_eq!(&stamp[20..], &disk[21..27], "crash line {line:?} vs log stamp {disk:?}");
        assert!(
            line.ends_with(
                "] CRASH PANIC on thread 'main' at src\\main.rs:703:9: failed printing to stdout\n"
            ),
            "{line}"
        );
    }
}
