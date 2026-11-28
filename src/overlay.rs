//! Non-activating, click-through screen-edge glow overlay (`WindowKind::PopUp`).
//! Lights up along the active outer screen edge proportional to push pressure and
//! flashes brightly when the pointer glides onto another laptop or arrives here.

use crate::config::GlowAccent;
use crate::edge::{MonitorRect, Side};
use crate::file_beam::format_bytes;
use crate::mesh::{ActiveGlow, EdgeDropPortal, LiveDragGhost, MeshCommand};
use crate::ui::{MONO, Tone, icon, sans};
use crate::{notify, send_cmd, win_input};
use gpui_kit::*;
use std::sync::atomic::Ordering;
use std::time::Instant;

pub const DROP_PORTAL_W: i32 = 316;
pub const DROP_PORTAL_H: i32 = 92;
pub const LIVE_GHOST_W: i32 = 296;
pub const LIVE_GHOST_H: i32 = 84;

pub struct IdentifyState {
    pub handles: Vec<AnyWindowHandle>,
    pub hide_at: Option<Instant>,
}
impl Global for IdentifyState {}

struct IdentifyBadgeView {
    index: usize,
    width: i32,
    height: i32,
}

impl Render for IdentifyBadgeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .rounded(px(16.))
            .bg(rgba(0x0b1324eb))
            .border_2()
            .border_color(rgb(0x38bdf8))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(38.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0x7dd3fc))
                    .child(format!("Display {}", self.index)),
            )
            .child(
                div()
                    .font_family(crate::ui::MONO)
                    .text_size(px(13.5))
                    .text_color(rgb(0xcbd5e1))
                    .child(format!("{} × {}", self.width, self.height)),
            )
    }
}

pub fn show_identify_displays(cx: &mut App, monitors: &[MonitorRect]) {
    close_identify_displays(cx);
    let mut handles = Vec::new();
    let bw = 240;
    let bh = 112;
    for (i, m) in monitors.iter().enumerate() {
        let scale = (win_input::monitor_dpi_at(m.x + m.width / 2, m.y + m.height / 2) as f32
            / 96.0)
            .clamp(1.0, 3.5);
        let phys_w = (bw as f32 * scale).round() as i32;
        let phys_h = (bh as f32 * scale).round() as i32;
        let cx_px = m.x + (m.width - phys_w) / 2;
        let cy_px = m.y + (m.height - phys_h) / 2;
        let bounds = Bounds::new(
            point(px(cx_px as f32 / scale), px(cy_px as f32 / scale)),
            size(px(bw as f32), px(bh as f32)),
        );
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            app_id: Some("dev.winglide.identify".into()),
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let disp_num = i + 1;
        let (w, h) = (m.width, m.height);
        let before = win_input::list_process_tool_hwnds();
        if let Ok(hnd) = cx.open_window(opts, |_win, cx| {
            cx.new(|_| IdentifyBadgeView {
                index: disp_num,
                width: w,
                height: h,
            })
        }) {
            if let Some(hwnd) = win_input::find_new_tool_hwnd(&before) {
                win_input::configure_popup_hwnd(hwnd, false, true, Some((cx_px, cy_px, None)));
            }
            handles.push(hnd.into());
        }
    }
    let st = cx.global_mut::<IdentifyState>();
    st.handles = handles;
    st.hide_at = Some(Instant::now() + std::time::Duration::from_millis(2400));
}

pub fn tick_identify_displays(cx: &mut App) {
    let expired = cx
        .try_global::<IdentifyState>()
        .and_then(|s| s.hide_at)
        .is_some_and(|t| Instant::now() >= t);
    if expired {
        close_identify_displays(cx);
    }
}

pub fn close_identify_displays(cx: &mut App) {
    let Some(st) = cx.try_global::<IdentifyState>() else {
        return;
    };
    if st.handles.is_empty() && st.hide_at.is_none() {
        return;
    };
    let handles: Vec<AnyWindowHandle> = std::mem::take(&mut cx.global_mut::<IdentifyState>().handles);
    cx.global_mut::<IdentifyState>().hide_at = None;
    for h in handles {
        if h.update(cx, |_, win, _| win.remove_window()).is_err() {
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, win, _| win.remove_window());
            });
        }
    }
}

pub struct GlowWindowState {
    pub handle: Option<AnyWindowHandle>,
    pub current: Option<(Side, i32, i32, i32, i32)>,
    pub pressure: f32,
    pub flash: bool,
    pub accent: GlowAccent,
}
impl Global for GlowWindowState {}

struct GlowOverlayView;

impl Render for GlowOverlayView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(st) = cx.try_global::<GlowWindowState>() else {
            return div().size_full();
        };
        let strength = if st.flash {
            0.95
        } else {
            (0.20 + st.pressure * 0.72).clamp(0.0, 0.92)
        };
        let hex = st.accent.rgb_hex();
        let r = ((hex >> 16) & 0xFF) as u32;
        let g = ((hex >> 8) & 0xFF) as u32;
        let b = (hex & 0xFF) as u32;
        let alpha_byte = (strength * 220.0).round() as u32;
        let packed = (r << 24) | (g << 16) | (b << 8) | alpha_byte;

        div()
            .size_full()
            .rounded(px(3.))
            .bg(rgba(packed))
    }
}

pub fn sync_glow_overlay(cx: &mut App, active: Option<&ActiveGlow>, accent: GlowAccent) {
    let Some(glow) = active else {
        close_glow_overlay(cx);
        return;
    };

    let thickness = if glow.flash { 8 } else { 5 };
    let m = glow.monitor;
    let (x, y, w, h) = match glow.side {
        Side::Left => (m.x, m.y, thickness, m.height),
        Side::Right => (m.right() - thickness + 1, m.y, thickness, m.height),
        Side::Top => (m.x, m.y, m.width, thickness),
        Side::Bottom => (m.x, m.bottom() - thickness + 1, m.width, thickness),
    };
    let geom = (glow.side, x, y, w, h);

    let same_geom = cx
        .try_global::<GlowWindowState>()
        .and_then(|s| s.current)
        .is_some_and(|g| g == geom);

    if same_geom
        && let Some(hnd) = cx.global::<GlowWindowState>().handle
        && hnd.update(cx, |_, _, _| {}).is_ok()
    {
        let st = cx.global_mut::<GlowWindowState>();
        st.pressure = glow.pressure;
        st.flash = glow.flash;
        st.accent = accent;
        let _ = hnd.update(cx, |_, win, _| win.refresh());
        return;
    }

    close_glow_overlay(cx);

    let scale = (win_input::monitor_dpi_at(x, y) as f32 / 96.0).clamp(1.0, 3.5);
    let bounds = Bounds::new(
        point(px(x as f32 / scale), px(y as f32 / scale)),
        size(
            px((w as f32 / scale).max(2.0)),
            px((h as f32 / scale).max(2.0)),
        ),
    );
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        app_id: Some("dev.winglide.glow".into()),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };

    let before = win_input::list_process_tool_hwnds();
    if let Ok(handle) = cx.open_window(opts, |_win, cx| cx.new(|_| GlowOverlayView)) {
        if let Some(hwnd) = win_input::find_new_tool_hwnd(&before) {
            win_input::configure_popup_hwnd(hwnd, false, false, Some((x, y, Some((w, h)))));
        } else {
            win_input::style_click_through_popups();
        }
        let st = cx.global_mut::<GlowWindowState>();
        st.handle = Some(handle.into());
        st.current = Some(geom);
        st.pressure = glow.pressure;
        st.flash = glow.flash;
        st.accent = accent;
    }
}

pub fn close_glow_overlay(cx: &mut App) {
    let Some(st) = cx.try_global::<GlowWindowState>() else {
        return;
    };
    let Some(handle) = st.handle else {
        return;
    };
    cx.global_mut::<GlowWindowState>().handle = None;
    cx.global_mut::<GlowWindowState>().current = None;
    if handle.update(cx, |_, win, _| win.remove_window()).is_err() {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, win, _| win.remove_window());
        });
    }
}

// =========================================================================
// Interactive Screen-Edge Folder & File Drop Portal (`IDropTarget` PopUp)
// =========================================================================

pub struct DropPortalState {
    pub handle: Option<AnyWindowHandle>,
    pub geom: Option<(String, Side, i32, i32)>,
    pub peer_id: String,
    pub peer_name: String,
    pub dest_label: String,
}
impl Global for DropPortalState {}

struct DropPortalView;

impl Render for DropPortalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(st) = cx.try_global::<DropPortalState>() else {
            return div().id("drop-portal-empty").size_full();
        };
        let pid = st.peer_id.clone();
        let pname = st.peer_name.clone();
        let pname_toast = pname.clone();
        let dest = st.dest_label.clone();

        div()
            .id("edge-drop-portal")
            .size_full()
            .rounded(px(12.))
            .bg(rgba(0x0b1628f4))
            .border_2()
            .border_color(rgb(0x38bdf8))
            .px(px(14.))
            .py(px(10.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .drag_over::<ExternalPaths>(|s, _, _, _| {
                s.bg(rgba(0x0f2a4af8)).border_color(rgb(0x22d3ee))
            })
            .on_drop(move |paths: &ExternalPaths, _win, cx| {
                let list = paths.paths().to_vec();
                if !list.is_empty() {
                    send_cmd(
                        cx,
                        MeshCommand::BeamPaths {
                            peer_id: pid.clone(),
                            paths: list,
                            is_clipboard: false,
                        },
                    );
                    notify(
                        cx,
                        Tone::Ok,
                        format!("Beaming dropped item(s) to {pname_toast}…"),
                    );
                }
                close_drop_portal_overlay(cx);
            })
            .child(
                div()
                    .size(px(38.))
                    .rounded(px(10.))
                    .bg(rgba(0x22d3ee28))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("folder-up", 19., rgb(0x38bdf8).into())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .font_family(sans())
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xf8fafc))
                            .truncate()
                            .child(format!("Drop to beam -> {pname}")),
                    )
                    .child(
                        div()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .text_color(rgb(0x94a3b8))
                            .truncate()
                            .child(format!("Saves to {dest} + Windows notification")),
                    ),
            )
    }
}

pub fn sync_drop_portal_overlay(cx: &mut App, active: Option<&EdgeDropPortal>) {
    let Some(portal) = active else {
        close_drop_portal_overlay(cx);
        return;
    };

    let m = portal.monitor;
    let (cx_pos, cy_pos) = portal.cursor_pos;
    let scale = (win_input::monitor_dpi_at(cx_pos, cy_pos) as f32 / 96.0).clamp(1.0, 3.5);
    let phys_pw = (DROP_PORTAL_W as f32 * scale).round() as i32;
    let phys_ph = (DROP_PORTAL_H as f32 * scale).round() as i32;
    let x = match portal.side {
        Side::Left => m.x + 8,
        Side::Right => (m.right() - phys_pw - 7).max(m.x),
        Side::Top | Side::Bottom => (cx_pos - phys_pw / 2)
            .clamp(m.x + 8, (m.right() - phys_pw - 8).max(m.x + 8)),
    };
    let y = match portal.side {
        Side::Top => m.y + 8,
        Side::Bottom => (m.bottom() - phys_ph - 7).max(m.y),
        Side::Left | Side::Right => (cy_pos - phys_ph / 2)
            .clamp(m.y + 8, (m.bottom() - phys_ph - 8).max(m.y + 8)),
    };

    // Keep portal pinned while cursor moves inside it so user can smoothly drop onto it!
    let already_up = cx
        .try_global::<DropPortalState>()
        .and_then(|s| s.geom.as_ref())
        .is_some_and(|(pid, side, ox, oy)| {
            pid == &portal.peer_id
                && *side == portal.side
                && (x - *ox).abs() <= 96
                && (y - *oy).abs() <= 96
        });

    if already_up
        && let Some(hnd) = cx.global::<DropPortalState>().handle
        && hnd.update(cx, |_, _, _| {}).is_ok()
    {
        return;
    }

    close_drop_portal_overlay(cx);
    let bounds = Bounds::new(
        point(px(x as f32 / scale), px(y as f32 / scale)),
        size(px(DROP_PORTAL_W as f32), px(DROP_PORTAL_H as f32)),
    );
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        app_id: Some("dev.winglide.dropportal".into()),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };

    {
        let st = cx.global_mut::<DropPortalState>();
        st.peer_id = portal.peer_id.clone();
        st.peer_name = portal.peer_name.clone();
        st.dest_label = portal.dest_label.clone();
        st.geom = Some((portal.peer_id.clone(), portal.side, x, y));
    }

    let before = win_input::list_process_tool_hwnds();
    if let Ok(handle) = cx.open_window(opts, |_win, cx| cx.new(|_| DropPortalView)) {
        if let Some(hwnd) = win_input::find_new_tool_hwnd(&before) {
            win_input::DROP_PORTAL_HWND.store(hwnd, Ordering::SeqCst);
            win_input::configure_popup_hwnd(hwnd, true, true, Some((x, y, None)));
        }
        cx.global_mut::<DropPortalState>().handle = Some(handle.into());
    }
}

pub fn close_drop_portal_overlay(cx: &mut App) {
    win_input::DROP_PORTAL_HWND.store(0, Ordering::SeqCst);
    let Some(st) = cx.try_global::<DropPortalState>() else {
        return;
    };
    let Some(handle) = st.handle else {
        return;
    };
    cx.global_mut::<DropPortalState>().handle = None;
    cx.global_mut::<DropPortalState>().geom = None;
    if handle.update(cx, |_, win, _| win.remove_window()).is_err() {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, win, _| win.remove_window());
        });
    }
}

// =========================================================================
// Live Cross-Screen Floating Drag Ghost Card (`120–240 Hz` Cursor-Tracked)
// =========================================================================

pub struct LiveDragGhostState {
    pub handle: Option<AnyWindowHandle>,
    pub transfer_id: u64,
    pub from_name: String,
    pub title: String,
    pub file_count: u32,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub is_folder: bool,
    pub target_label: String,
    pub dropped_flash: bool,
}
impl Global for LiveDragGhostState {}

struct LiveDragGhostView;

impl Render for LiveDragGhostView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(st) = cx.try_global::<LiveDragGhostState>() else {
            return div().size_full();
        };
        let border_col = if st.dropped_flash {
            rgb(0x34d399)
        } else {
            rgb(0x38bdf8)
        };
        let bg_col = if st.dropped_flash {
            rgba(0x06281ef6)
        } else {
            rgba(0x0b1628f4)
        };
        let badge_bg = if st.dropped_flash {
            rgba(0x34d39930)
        } else {
            rgba(0x38bdf828)
        };
        let icon_name = if st.dropped_flash {
            "circle-check"
        } else if st.is_folder {
            "folder"
        } else {
            "file"
        };
        let frac = if st.total_bytes > 0 {
            (st.done_bytes as f32 / st.total_bytes as f32).clamp(0.08, 1.0)
        } else {
            1.0
        };
        let sub_text = if st.dropped_flash {
            st.target_label.clone()
        } else {
            format!("Release mouse -> {}", st.target_label)
        };
        let meta = format!(
            "{} file{} · {}",
            st.file_count,
            if st.file_count == 1 { "" } else { "s" },
            format_bytes(st.total_bytes)
        );

        div()
            .size_full()
            .rounded(px(13.))
            .bg(bg_col)
            .border_2()
            .border_color(border_col)
            .px(px(13.))
            .py(px(9.))
            .flex()
            .flex_col()
            .justify_between()
            .font_family(sans())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .size(px(36.))
                            .flex_none()
                            .rounded(px(9.))
                            .bg(badge_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(icon_name, 18., border_col.into())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(0xf8fafc))
                                            .truncate()
                                            .child(st.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .font_family(MONO)
                                            .text_size(px(10.5))
                                            .text_color(rgb(0x94a3b8))
                                            .child(meta),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .text_color(if st.dropped_flash {
                                        rgb(0x6ee7b7)
                                    } else {
                                        rgb(0x7dd3fc)
                                    })
                                    .truncate()
                                    .child(sub_text),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(4.))
                    .rounded_full()
                    .bg(rgba(0x1e293bcc))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative(if st.dropped_flash { 1.0 } else { frac }))
                            .rounded_full()
                            .bg(border_col),
                    ),
            )
    }
}

pub fn sync_live_drag_ghost_overlay(cx: &mut App, active: Option<&LiveDragGhost>) {
    let Some(ghost) = active else {
        close_live_drag_ghost_overlay(cx);
        return;
    };

    let phys_x = ghost.cursor_pos.0 + 18;
    let phys_y = ghost.cursor_pos.1 + 18;

    let existing_ok = cx
        .try_global::<LiveDragGhostState>()
        .and_then(|s| s.handle.map(|h| (s.transfer_id, h)))
        .and_then(|(tid, h)| {
            if tid == ghost.transfer_id && h.update(cx, |_, _, _| {}).is_ok() {
                Some(h)
            } else {
                None
            }
        });

    if let Some(hnd) = existing_ok {
        let changed = {
            let st = cx.global_mut::<LiveDragGhostState>();
            let ch = st.done_bytes != ghost.done_bytes
                || st.target_label != ghost.target_label
                || st.dropped_flash != ghost.dropped_flash;
            st.done_bytes = ghost.done_bytes;
            st.target_label = ghost.target_label.clone();
            st.dropped_flash = ghost.dropped_flash;
            ch
        };
        if changed {
            let _ = hnd.update(cx, |_, win, _| win.refresh());
        }
        return;
    }

    close_live_drag_ghost_overlay(cx);

    let scale = (win_input::monitor_dpi_at(phys_x, phys_y) as f32 / 96.0).clamp(1.0, 3.5);
    let bounds = Bounds::new(
        point(px(phys_x as f32 / scale), px(phys_y as f32 / scale)),
        size(px(LIVE_GHOST_W as f32), px(LIVE_GHOST_H as f32)),
    );
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        app_id: Some("dev.winglide.dragghost".into()),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };

    {
        let st = cx.global_mut::<LiveDragGhostState>();
        st.transfer_id = ghost.transfer_id;
        st.from_name = ghost.from_name.clone();
        st.title = ghost.title.clone();
        st.file_count = ghost.file_count;
        st.total_bytes = ghost.total_bytes;
        st.done_bytes = ghost.done_bytes;
        st.is_folder = ghost.is_folder;
        st.target_label = ghost.target_label.clone();
        st.dropped_flash = ghost.dropped_flash;
    }

    let before = win_input::list_process_tool_hwnds();
    if let Ok(handle) = cx.open_window(opts, |_win, cx| cx.new(|_| LiveDragGhostView)) {
        if let Some(hwnd) = win_input::find_new_tool_hwnd(&before) {
            win_input::configure_popup_hwnd(hwnd, false, true, Some((phys_x, phys_y, None)));
            win_input::LIVE_DRAG_GHOST_HWND.store(hwnd, Ordering::SeqCst);
        }
        cx.global_mut::<LiveDragGhostState>().handle = Some(handle.into());
    }
}

pub fn close_live_drag_ghost_overlay(cx: &mut App) {
    win_input::LIVE_DRAG_GHOST_HWND.store(0, Ordering::SeqCst);
    let Some(st) = cx.try_global::<LiveDragGhostState>() else {
        return;
    };
    let Some(handle) = st.handle else {
        return;
    };
    cx.global_mut::<LiveDragGhostState>().handle = None;
    if handle.update(cx, |_, win, _| win.remove_window()).is_err() {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, win, _| win.remove_window());
        });
    }
}
