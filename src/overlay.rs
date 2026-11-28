//! Non-activating, click-through screen-edge glow overlay (`WindowKind::PopUp`).
//! Lights up along the active outer screen edge proportional to push pressure and
//! flashes brightly when the pointer glides onto another laptop or arrives here.

use crate::config::GlowAccent;
use crate::edge::{MonitorRect, Side};
use crate::mesh::ActiveGlow;
use crate::win_input;
use gpui_kit::*;
use std::time::Instant;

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
        let cx_px = m.x + (m.width - bw) / 2;
        let cy_px = m.y + (m.height - bh) / 2;
        let bounds = Bounds::new(
            point(px(cx_px as f32), px(cy_px as f32)),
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
        if let Ok(hnd) = cx.open_window(opts, |_win, cx| {
            cx.new(|_| IdentifyBadgeView {
                index: disp_num,
                width: w,
                height: h,
            })
        }) {
            handles.push(hnd.into());
        }
    }
    win_input::style_click_through_popups();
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

    let bounds = Bounds::new(point(px(x as f32), px(y as f32)), size(px(w as f32), px(h as f32)));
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

    if let Ok(handle) = cx.open_window(opts, |_win, cx| cx.new(|_| GlowOverlayView)) {
        win_input::style_click_through_popups();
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
