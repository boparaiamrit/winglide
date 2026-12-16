//! Clean, simplified GPUI Kit interface for WinGlide:
//! 1. Overview (Desk Map + Simple Shared Mic Switcher & Live Voice Bar + Drag & Drop Box + Connected Laptops)
//! 2. Pair Laptop (Simple 6-Digit Code + Nearby Laptops)
//! 3. Mouse & Mic (Pointer Speed, Edge Feel, Shared Microphone & Shortcuts in Plain English)
//! 4. System & Logs (1-Click Reload, Sync App to Other Laptop, Startup, Theme & Live Logs)

use crate::audio_bridge::{
    open_sound_control_panel_playback, open_sound_control_panel_recording,
    provision_named_control_panel_mic,
};
use crate::cam_bridge::{open_windows_camera_app, run_vcam_register_elevated};
use crate::config::{
    self, BeamDest, CamShareMode, GlowAccent, MicShareMode, SpeakerShareMode, TRIGGER_VK_CHOICES,
    TriggerStyle, firewall_powershell_command, reveal_in_explorer, trigger_vk_label,
};
use crate::direct_radio::BleNearbySighting;
use crate::edge::Side;
use crate::file_beam::{format_bytes, spawn_pick_folder_dialog};
use crate::helpers_cleanup::{self, CleanupPhase, HelperScope};
use crate::mesh::{MeshCommand, MeshSnapshot};
use crate::ui::*;
use crate::{
    AppState, Page, app, go, go_back, go_forward, hide_main_window, notify, send_cmd, set_theme,
    start_helper_uninstall, update_cfg,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::rc::Rc;
use std::time::Duration;

pub fn root(window: &mut Window, cx: &mut App) -> AnyElement {
    let p = pal(cx);
    let title = titlebar(&p, cx);
    let rail_el = icon_rail(&p, cx);
    let content = main_panel(&p, window, cx);
    let toast_el = toast_overlay(&p, cx);

    div()
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .bg(if window_material() { p.glass } else { p.side })
        .text_color(p.text)
        .font_family(sans())
        .text_size(px(BODY))
        .child(title)
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_row()
                .child(rail_el)
                .child(content),
        )
        .when_some(toast_el, |d, t| d.child(t))
        .into_any_element()
}

fn nav_icon_btn(id: &str, p: &Pal, ic: &str, dim: bool) -> Stateful<Div> {
    let pp = *p;
    div()
        .id(sid(id))
        .cursor_pointer()
        .size(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .hover(move |s| s.bg(pp.surface2))
        .child(icon(ic, 16., if dim { p.text3 } else { p.text2 }))
}

fn titlebar(p: &Pal, cx: &App) -> Div {
    let st = app(cx);
    let can_back = !st.back.is_empty();
    let can_fwd = !st.fwd.is_empty();
    let menu_open = st.menu_open.clone();
    let driving_name = st.snap.driving_peer.as_ref().and_then(|id| {
        st.snap
            .config
            .peers
            .iter()
            .find(|x| &x.id == id)
            .map(|x| x.display_name().to_string())
    });
    let driven_name = st.snap.driven_by_peer.as_ref().and_then(|id| {
        st.snap
            .config
            .peers
            .iter()
            .find(|x| &x.id == id)
            .map(|x| x.display_name().to_string())
    });
    let pp = *p;

    let mut bar = div()
        .h(px(44.))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .pl(px(12.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .pr(px(8.))
                .child(
                    div()
                        .size(px(22.))
                        .rounded(px(6.))
                        .bg(p.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("radio-tower", 13., p.accent_text)),
                )
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.5))
                        .text_color(p.text)
                        .child("WinGlide"),
                ),
        )
        .child(nav_icon_btn("tb-back", p, "chevron-left", !can_back).on_click(|_, _, cx| go_back(cx)))
        .child(nav_icon_btn("tb-fwd", p, "chevron-right", !can_fwd).on_click(|_, _, cx| go_forward(cx)))
        .child(div().w(px(6.)));

    for (key, label) in [("file", "File"), ("view", "View"), ("help", "Help")] {
        let is_open = menu_open.as_deref() == Some(key);
        let k = key.to_string();
        let mut m = div().flex().flex_col().child(
            div()
                .id(sid(format!("menu-{key}")))
                .cursor_pointer()
                .px(px(9.))
                .py(px(4.))
                .rounded(px(6.))
                .text_size(px(13.5))
                .text_color(if is_open { pp.text } else { pp.text2 })
                .when(is_open, |d| d.bg(pp.surface2))
                .hover(move |s| s.bg(pp.surface2).text_color(pp.text))
                .child(label)
                .on_click(move |_, _, cx| {
                    let s = cx.global_mut::<AppState>();
                    s.menu_open = if s.menu_open.as_deref() == Some(k.as_str()) {
                        None
                    } else {
                        Some(k.clone())
                    };
                    cx.refresh_windows();
                }),
        );
        if is_open {
            m = m.child(
                deferred(anchored().snap_to_window().child(menu_dropdown(p, key, cx)))
                    .with_priority(3),
            );
        }
        bar = bar.child(m);
    }

    bar = bar.child(
        div()
            .id("tb-drag")
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .window_control_area(WindowControlArea::Drag)
            .when_some(driving_name, |d, n| {
                d.child(pill(&pp, Tone::Accent, format!("On {n}"), true))
            })
            .when_some(driven_name, |d, n| {
                d.child(pill(&pp, Tone::Info, format!("Controlled by {n}"), true))
            })
            .when(st.snap.mic_tx_active, |d| {
                d.child(pill(&pp, Tone::Ok, "Sending Mic", true))
            })
            .when(st.snap.mic_rx_active, |d| {
                d.child(pill(&pp, Tone::Info, "Using Remote Mic", true))
            })
            .when(st.snap.cam_tx_active, |d| {
                d.child(pill(&pp, Tone::Ok, "Sharing Camera", true))
            })
            .when(st.snap.cam_rx_active, |d| {
                d.child(pill(&pp, Tone::Info, "Remote Camera Live", true))
            })
            .when(st.snap.speaker_rx_active, |d| {
                d.child(pill(&pp, Tone::Ok, "Sharing Speaker", true))
            })
            .when(st.snap.speaker_tx_active, |d| {
                d.child(pill(&pp, Tone::Info, "Using Remote Speaker", true))
            })
            .when_some(st.snap.active_beam.as_ref(), |d, bm| {
                let pct = if bm.total_bytes > 0 {
                    ((bm.done_bytes as f64 / bm.total_bytes as f64) * 100.0).round() as u32
                } else {
                    100
                };
                d.child(pill(
                    &pp,
                    Tone::Accent,
                    format!(
                        "{} {} · {}%",
                        if bm.sending { "Sending" } else { "Receiving" },
                        bm.title,
                        pct.min(100)
                    ),
                    true,
                ))
            }),
    );

    if cfg!(windows) {
        let wc = |id: &str, ic: &str, area: WindowControlArea, close: bool| {
            div()
                .id(sid(id))
                .w(px(46.))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                .hover(move |s| {
                    if close {
                        s.bg(rgb(0xc42b1c))
                    } else {
                        s.bg(pp.surface2)
                    }
                })
                .child(icon(ic, 14., pp.text2))
        };
        bar = bar
            .child(wc("wc-min", "minus", WindowControlArea::Min, false))
            .child(wc("wc-max", "square", WindowControlArea::Max, false))
            .child(wc("wc-close", "x", WindowControlArea::Close, true));
    }
    bar
}

fn menu_dropdown(p: &Pal, key: &str, cx: &App) -> Div {
    let paused = app(cx).snap.config.paused;
    let theme = app(cx).snap.config.theme.clone();
    let pp = *p;
    let k = key.to_string();

    type ActionFn = Rc<dyn Fn(&mut Window, &mut App)>;
    let item = |label: &str, hint: Option<&str>, check: bool, f: ActionFn| -> (String, Option<String>, bool, ActionFn) {
        (label.to_string(), hint.map(|s| s.to_string()), check, f)
    };

    let entries: Vec<(String, Option<String>, bool, ActionFn)> = match key {
        "file" => vec![
            item("Reload Both Laptops", None, false, Rc::new(|_, cx| send_cmd(cx, MeshCommand::ReloadAll))),
            item("Reload This App", None, false, Rc::new(|_, cx| send_cmd(cx, MeshCommand::RestartSelf))),
            item("Pair a Laptop…", Some("Ctrl+P"), false, Rc::new(|_, cx| go(cx, Page::Pair))),
            item("Bring Cursor Home", Some("Right Ctrl ×2"), false, Rc::new(|_, cx| send_cmd(cx, MeshCommand::BringInputHome))),
            item(
                if paused { "Resume Screen Crossing" } else { "Pause Screen Crossing" },
                None,
                paused,
                Rc::new(move |_, cx| send_cmd(cx, MeshCommand::SetPaused(!paused))),
            ),
            item("Open Data Folder", None, false, Rc::new(|_, _| config::open_folder(&config::data_dir()))),
            item("Uninstall Helpers…", None, false, Rc::new(|_, cx| go(cx, Page::System))),
            item("Hide to System Tray", Some("Ctrl+Q"), false, Rc::new(|_, cx| hide_main_window(cx))),
        ],
        "view" => vec![
            item("Overview", Some("Ctrl+1"), false, Rc::new(|_, cx| go(cx, Page::Overview))),
            item("Pair Laptop", Some("Ctrl+2"), false, Rc::new(|_, cx| go(cx, Page::Pair))),
            item("Mouse, Audio & Cam", Some("Ctrl+3"), false, Rc::new(|_, cx| go(cx, Page::Crossing))),
            item("System & Logs", Some("Ctrl+4"), false, Rc::new(|_, cx| go(cx, Page::System))),
            item("Theme: System", None, theme == "system", Rc::new(|_, cx| set_theme(cx, "system".into()))),
            item("Theme: Dark", None, theme == "dark", Rc::new(|_, cx| set_theme(cx, "dark".into()))),
            item("Theme: Light", None, theme == "light", Rc::new(|_, cx| set_theme(cx, "light".into()))),
        ],
        _ => vec![
            item(
                concat!("WinGlide v", env!("CARGO_PKG_VERSION")),
                None,
                false,
                Rc::new(|_, cx| {
                    notify(
                        cx,
                        Tone::Info,
                        concat!("WinGlide v", env!("CARGO_PKG_VERSION"), " · Seamless Windows Multi-Laptop Control"),
                    )
                }),
            ),
            item(
                "Emergency Cursor Rescue: Ctrl+Alt+Home",
                None,
                false,
                Rc::new(|_, cx| notify(cx, Tone::Neutral, "Press Ctrl+Alt+Home anytime to bring your cursor back here")),
            ),
        ],
    };

    div()
        .occlude()
        .mt(px(34.))
        .min_w(px(240.))
        .p(px(4.))
        .rounded(px(8.))
        .bg(p.surface2)
        .border_1()
        .border_color(p.line2)
        .shadow_lg()
        .flex()
        .flex_col()
        .on_mouse_down_out(move |_, _, cx| {
            let s = cx.global_mut::<AppState>();
            if s.menu_open.as_deref() == Some(k.as_str()) {
                s.menu_open = None;
                cx.refresh_windows();
            }
        })
        .children(entries.into_iter().enumerate().map(move |(i, (lbl, hint, chk, run))| {
            div()
                .id(sid(format!("dd-{i}")))
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .h(px(30.))
                .px(px(10.))
                .rounded(px(5.))
                .text_size(px(13.))
                .hover(move |s| s.bg(pp.surface3))
                .child(div().flex_1().child(lbl))
                .when_some(hint, |d, h| d.child(div().text_size(px(12.)).text_color(pp.text3).child(h)))
                .when(chk, |d| d.child(icon("check", 14., pp.accent_text)))
                .on_click(move |_, win, cx| {
                    cx.global_mut::<AppState>().menu_open = None;
                    run(win, cx);
                    cx.refresh_windows();
                })
        }))
}

fn icon_rail(p: &Pal, cx: &App) -> Div {
    let st = app(cx);
    let cur = st.page;
    let nearby_pairable = st.snap.nearby.iter().any(|n| n.pair_id.is_some());
    let connected_count = st
        .snap
        .peer_status
        .values()
        .filter(|s| s.connected_out || s.connected_in)
        .count();
    let paused = st.snap.config.paused;
    let pp = *p;

    let item = |id: &str, ic: &str, label: &str, target: Page, badge: bool| {
        let on = cur == target;
        div()
            .id(sid(format!("rail-{id}")))
            .cursor_pointer()
            .w(px(178.))
            .h(px(36.))
            .px(px(11.))
            .rounded(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .relative()
            .when(on, |d| d.bg(pp.rail_on).shadow_sm())
            .when(!on, |d| d.hover(move |s| s.bg(pp.rail_hover)))
            .child(icon(ic, 17., if on { pp.accent_text } else { pp.text3 }))
            .child(
                div()
                    .flex_1()
                    .text_size(px(13.5))
                    .font_weight(if on {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if on { pp.text } else { pp.text2 })
                    .child(label.to_string()),
            )
            .when(badge, |d| {
                d.child(div().size(px(8.)).rounded_full().bg(pp.accent))
            })
            .on_click(move |_, _, cx| go(cx, target))
    };

    let status_dot_col = if paused {
        p.amber
    } else if connected_count > 0 {
        p.green
    } else {
        p.text3
    };
    let status_line = if paused {
        "Paused".to_string()
    } else if connected_count > 0 {
        format!("{connected_count} laptop{} connected", if connected_count == 1 { "" } else { "s" })
    } else {
        "No laptop connected".to_string()
    };

    div()
        .w(px(202.))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(12.))
        .pt(px(8.))
        .pb(px(14.))
        .bg(p.rail)
        .border_r_1()
        .border_color(p.rail_line)
        .child(item("overview", "house", "Overview", Page::Overview, false))
        .child(item("pair", "plus", "Pair Laptop", Page::Pair, nearby_pairable))
        .child(item("crossing", "sliders-horizontal", "Mouse, Audio & Cam", Page::Crossing, false))
        .child(item("system", "shield-check", "System & Logs", Page::System, false))
        .child(div().flex_1())
        .child(
            div()
                .p(px(10.))
                .rounded(px(9.))
                .bg(p.surface)
                .border_1()
                .border_color(p.line)
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(7.))
                        .child(dot(status_dot_col))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text)
                                .child(status_line),
                        ),
                )
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(11.5))
                        .text_color(p.text3)
                        .child(format!(
                            "v{} · {}",
                            env!("CARGO_PKG_VERSION"),
                            st.snap.lan_ip
                        )),
                ),
        )
}

fn main_panel(p: &Pal, window: &mut Window, cx: &mut App) -> AnyElement {
    let page = app(cx).page;
    let scroll_handle = app(cx).scroll.clone();
    let body = match page {
        Page::Overview => overview_page(p, cx),
        Page::Pair => pair_page(p, window, cx),
        Page::Crossing => crossing_page(p, cx),
        Page::System => system_page(p, window, cx),
    };

    div()
        .flex_1()
        .min_w(px(0.))
        .mr(px(8.))
        .mb(px(8.))
        .rounded(px(11.))
        .bg(p.bg)
        .border_1()
        .border_color(p.line)
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .id(sid(format!("panel-scroll-{page:?}")))
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .track_scroll(&scroll_handle)
                .child(
                    div()
                        .w_full()
                        .px(px(28.))
                        .pt(px(22.))
                        .pb(px(36.))
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(
                            div()
                                .w_full()
                                .max_w(px(960.))
                                .flex()
                                .flex_col()
                                .gap(px(18.))
                                .child(body),
                        ),
                ),
        )
        .into_any_element()
}

// =========================================================================
// Full-Name Hardware Device Picker Dropdown (Mic, Speaker, Webcam)
// =========================================================================

struct DeviceChoice {
    value: String,
    label: String,
    badge: Option<String>,
}

fn clean_short_peer(name: &str, max_chars: usize) -> String {
    let trimmed = name.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    let clean = head.trim_end_matches(|c: char| matches!(c, '-' | '_' | ' ' | '.'));
    if clean.is_empty() {
        format!("{head}…")
    } else {
        format!("{clean}…")
    }
}

fn is_bluetooth_audio_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.contains("bluetooth")
        || l.contains("poly")
        || l.contains("hands-free")
        || l.contains("hf audio")
        || l.contains("airpods")
        || l.contains("galaxy buds")
        || l.contains("bose")
        || l.contains("jbl")
        || l.contains("sony wh")
        || l.contains("sony wf")
}

fn device_badge(name: &str, is_default: bool) -> Option<String> {
    let bt = is_bluetooth_audio_name(name);
    match (is_default, bt) {
        (true, true) => Some("Default · Bluetooth".into()),
        (true, false) => Some("Default".into()),
        (false, true) => Some("Bluetooth".into()),
        (false, false) => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn device_picker_row(
    p: &Pal,
    menu_key: &str,
    open_menu: Option<&str>,
    ic: &'static str,
    field_label: String,
    selected_value: &str,
    selected_display: String,
    choices: Vec<DeviceChoice>,
    on_pick: Rc<dyn Fn(String, &mut App)>,
    on_refresh: Rc<dyn Fn(&mut App)>,
) -> Div {
    let pp = *p;
    let is_open = open_menu == Some(menu_key);
    let key_toggle = menu_key.to_string();
    let id_trig = format!("dev-pick-{menu_key}");
    let id_ref = format!("dev-ref-{menu_key}");
    let device_count = choices.len().saturating_sub(1);

    let top_row = div()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .w(px(136.))
                .flex_none()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.text2)
                .truncate()
                .child(field_label),
        )
        .child(
            div()
                .id(sid(id_trig))
                .cursor_pointer()
                .flex_1()
                .min_w(px(220.))
                .h(px(32.))
                .px(px(11.))
                .rounded(px(8.))
                .bg(p.surface2)
                .border_1()
                .border_color(if is_open { p.accent } else { p.line2 })
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .hover(move |s| s.border_color(pp.accent))
                .child(icon(ic, 13.5, if is_open { p.accent_text } else { p.text3 }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .truncate()
                        .child(selected_display),
                )
                .when(device_count > 0, |d| {
                    d.child(chip(
                        p,
                        format!(
                            "{device_count} {}",
                            if device_count == 1 { "device" } else { "devices" }
                        ),
                    ))
                })
                .child(icon(
                    if is_open { "chevron-up" } else { "chevron-down" },
                    14.,
                    if is_open { p.accent_text } else { p.text3 },
                ))
                .on_click(move |_, _, cx| {
                    let s = cx.global_mut::<AppState>();
                    s.menu_open = None;
                    s.device_menu_open =
                        if s.device_menu_open.as_deref() == Some(key_toggle.as_str()) {
                            None
                        } else {
                            Some(key_toggle.clone())
                        };
                    cx.refresh_windows();
                }),
        )
        .child(
            div()
                .id(sid(id_ref))
                .cursor_pointer()
                .size(px(32.))
                .flex_none()
                .rounded(px(8.))
                .bg(p.surface2)
                .border_1()
                .border_color(p.line2)
                .flex()
                .items_center()
                .justify_center()
                .hover(move |s| s.bg(pp.surface3).border_color(pp.accent))
                .child(icon("refresh-cw", 13.5, p.text2))
                .on_click(move |_, _, cx| on_refresh(cx)),
        );

    let mut root_col = div().w_full().flex().flex_col().gap(px(6.)).child(top_row);

    // Inline expanded device list: NEVER clipped by `overflow_y_scroll()` at any scroll position!
    if is_open {
        let sel_owned = selected_value.to_string();
        let menu_prefix = menu_key.to_string();
        let list_panel = div()
            .w_full()
            .p(px(5.))
            .rounded(px(9.))
            .bg(pp.code)
            .border_1()
            .border_color(pp.accent)
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(choices.into_iter().enumerate().map(move |(i, ch)| {
                let active = ch.value == sel_owned;
                let val_click = ch.value.clone();
                let cb = Rc::clone(&on_pick);
                div()
                    .id(sid(format!("dev-opt-{menu_prefix}-{i}")))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(9.))
                    .min_h(px(34.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(7.))
                    .when(active, |d| d.bg(pp.surface2))
                    .hover(move |s| s.bg(pp.surface2))
                    .child(icon(ic, 13.5, if active { pp.green } else { pp.text3 }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(12.5))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active { pp.text } else { pp.text2 })
                            .child(ch.label),
                    )
                    .when_some(ch.badge, |d, b| d.child(chip(&pp, b)))
                    .when(active, |d| d.child(icon("check", 14., pp.green)))
                    .on_click(move |_, _, cx| {
                        cx.global_mut::<AppState>().device_menu_open = None;
                        cb(val_click.clone(), cx);
                        cx.refresh_windows();
                    })
            }));
        root_col = root_col.child(list_panel);
    }

    root_col
}

// =========================================================================
// Shared Clean Microphone Card (Plain English + Smooth Full-Width Meter Bar)
// =========================================================================

fn shared_mic_card(p: &Pal, snap: &MeshSnapshot, id_prefix: &str, open_menu: Option<&str>) -> Div {
    let peer_entry = snap
        .config
        .peers
        .iter()
        .find(|pr| {
            snap.peer_status
                .get(&pr.id)
                .is_some_and(|s| s.connected_out || s.connected_in)
        })
        .or_else(|| snap.config.peers.first());

    let peer_name = peer_entry
        .map(|pr| pr.display_name().to_string())
        .unwrap_or_else(|| "Other Laptop".into());
    let peer_id = peer_entry.map(|pr| pr.id.clone()).unwrap_or_default();
    let short_peer = clean_short_peer(&peer_name, 22);
    let active_tab_bg = if p.dark { p.surface2 } else { p.surface };

    let remote_sending = peer_entry
        .and_then(|pr| snap.peer_diags.get(&pr.id))
        .is_some_and(|d| d.mic_share_mode != "off" || d.mic_tx_active)
        || snap.mic_rx_active;

    let current_choice = if snap.config.mic_share_mode != MicShareMode::Off {
        "send_mine"
    } else if remote_sending {
        "use_remote"
    } else {
        "off"
    };

    let level_pct = if snap.mic_tx_active {
        snap.mic_tx_level.min(100)
    } else if snap.mic_rx_active {
        snap.mic_rx_level.min(100)
    } else {
        0
    };

    let status_el: AnyElement = match current_choice {
        "send_mine" => {
            let src_name = if snap.mic_tx_device.is_empty() {
                "This Laptop's Mic"
            } else {
                snap.mic_tx_device.as_str()
            };
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .text_size(px(12.5))
                .text_color(p.text3)
                .child(if snap.mic_tx_active {
                    format!("Sending '{src_name}'")
                } else {
                    "Ready to send this laptop's mic".to_string()
                })
                .child(icon("arrow-right", 12.5, p.accent_text))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text2)
                        .child(peer_name.clone()),
                )
                .into_any_element()
        }
        "use_remote" => {
            let txt = if snap.mic_rx_active {
                format!("Receiving {peer_name}'s mic into Windows Sound")
            } else if snap.audio_inventory.virtual_mic_capture_id.is_none() {
                "Click 'Install Virtual Mic' once so Windows Sound can use the shared mic".into()
            } else {
                format!("Connected to {peer_name}'s mic — speak into {peer_name} to test")
            };
            muted(p, txt).into_any_element()
        }
        _ => muted(p, "Off — each laptop is using its own microphone").into_any_element(),
    };

    let pid_off = peer_id.clone();
    let pid_send = peer_id.clone();
    let pnm_send = peer_name.clone();
    let pid_recv = peer_id.clone();
    let pnm_recv = peer_name.clone();
    let has_vmic = snap.audio_inventory.virtual_mic_capture_id.is_some();
    let vmic_is_def = snap.audio_inventory.virtual_mic_is_default;
    let vmic_id = snap.audio_inventory.virtual_mic_capture_id.clone();
    let vmic_needs_rename = snap
        .audio_inventory
        .virtual_mic_capture_name
        .as_deref()
        .is_some_and(|n| n.to_ascii_lowercase().contains("cable output"));
    let peer_nm_setup = peer_name.clone();
    let peer_nm_rename = peer_name.clone();

    let pp = *p;
    let is_off = current_choice == "off";
    let is_send = current_choice == "send_mine";
    let is_recv = current_choice == "use_remote";

    let remote_mic_diag = if is_recv {
        snap.peer_diags.get(&peer_id).filter(|d| !d.physical_mics.is_empty())
    } else {
        None
    };
    let mic_picker = if let Some(rd) = remote_mic_diag {
        let cur_val = if rd.mic_input_source.is_empty() {
            "default".to_string()
        } else {
            rd.mic_input_source.clone()
        };
        let def_m = if !rd.mic_tx_device.is_empty() {
            rd.mic_tx_device.as_str()
        } else {
            rd.physical_mics
                .first()
                .map(|s| s.as_str())
                .unwrap_or("System Default")
        };
        let mut choices = vec![DeviceChoice {
            value: "default".into(),
            label: format!("{peer_name} Default ({def_m})"),
            badge: Some("Auto".into()),
        }];
        for dev in &rd.physical_mics {
            choices.push(DeviceChoice {
                value: dev.clone(),
                label: dev.clone(),
                badge: device_badge(dev, dev == def_m),
            });
        }
        let disp = if cur_val == "default" {
            format!("{short_peer} Default · {def_m}")
        } else {
            cur_val.clone()
        };
        let pid_set = peer_id.clone();
        let pnm_set = peer_name.clone();
        device_picker_row(
            p,
            &format!("{id_prefix}-mic-dev"),
            open_menu,
            "mic",
            format!("{short_peer} Mic"),
            &cur_val,
            disp,
            choices,
            Rc::new(move |val, cx| {
                send_cmd(
                    cx,
                    MeshCommand::SetPeerDevice {
                        peer_id: pid_set.clone(),
                        kind: "mic".into(),
                        device: val.clone(),
                    },
                );
                notify(cx, Tone::Ok, format!("Switched {pnm_set}'s mic to {val}"));
            }),
            Rc::new(|cx| {
                send_cmd(cx, MeshCommand::RefreshAudioInventory);
                notify(cx, Tone::Info, "Refreshed microphones");
            }),
        )
    } else {
        let phys_mics: Vec<&String> = snap
            .audio_inventory
            .input_devices
            .iter()
            .filter(|n| !crate::audio_bridge::is_virtual_cable_name(n))
            .collect();
        let default_phys_mic = if !snap.audio_inventory.default_mic_name.is_empty()
            && !crate::audio_bridge::is_virtual_cable_name(&snap.audio_inventory.default_mic_name)
        {
            snap.audio_inventory.default_mic_name.as_str()
        } else {
            phys_mics
                .first()
                .map(|s| s.as_str())
                .unwrap_or("System Default")
        };
        let mut mic_choices: Vec<DeviceChoice> = vec![DeviceChoice {
            value: "default".into(),
            label: format!("Windows Default ({default_phys_mic})"),
            badge: Some("Auto".into()),
        }];
        for dev in &phys_mics {
            mic_choices.push(DeviceChoice {
                value: (*dev).clone(),
                label: (*dev).clone(),
                badge: device_badge(dev, dev.as_str() == default_phys_mic),
            });
        }
        if snap.config.mic_input_source != "default"
            && !mic_choices
                .iter()
                .any(|c| c.value == snap.config.mic_input_source)
        {
            mic_choices.push(DeviceChoice {
                value: snap.config.mic_input_source.clone(),
                label: snap.config.mic_input_source.clone(),
                badge: Some("Unplugged".into()),
            });
        }
        let mic_selected_display = if snap.config.mic_input_source == "default" {
            format!("Windows Default · {default_phys_mic}")
        } else {
            snap.config.mic_input_source.clone()
        };
        device_picker_row(
            p,
            &format!("{id_prefix}-mic-dev"),
            open_menu,
            "mic",
            "Mic to Share".into(),
            &snap.config.mic_input_source,
            mic_selected_display,
            mic_choices,
            Rc::new(|val, cx| {
                let lbl = if val == "default" {
                    "Windows Default Microphone".to_string()
                } else {
                    val.clone()
                };
                update_cfg(cx, move |c| c.mic_input_source = val.clone());
                notify(cx, Tone::Ok, format!("Shared mic set to {lbl}"));
            }),
            Rc::new(|cx| {
                send_cmd(cx, MeshCommand::RefreshAudioInventory);
                notify(cx, Tone::Info, "Refreshed microphones & speakers");
            }),
        )
    };

    cardbox(p)
        .p(px(18.))
        .gap(px(12.))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(220.))
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .child(h2(p, "Shared Microphone"))
                                .when(has_vmic && vmic_is_def, |d| {
                                    d.child(pill(p, Tone::Ok, "Selected in Windows", true))
                                }),
                        )
                        .child(status_el),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .when(!has_vmic, |d| {
                            let pnm = peer_nm_setup.clone();
                            d.child(
                                button(
                                    sid(format!("{id_prefix}-install-vmic")),
                                    p,
                                    Kind::Secondary,
                                    true,
                                    Some("download"),
                                    Some("Install Virtual Mic"),
                                )
                                .on_click(move |_, _, cx| match provision_named_control_panel_mic(&pnm) {
                                    Ok(lbl) => {
                                        send_cmd(cx, MeshCommand::RefreshAudioInventory);
                                        notify(cx, Tone::Ok, format!("Installing '{lbl}'…"));
                                    }
                                    Err(e) => notify(cx, Tone::Err, e),
                                }),
                            )
                        })
                        .when(has_vmic && vmic_needs_rename, |d| {
                            let pnm = peer_nm_rename.clone();
                            d.child(
                                button(
                                    sid(format!("{id_prefix}-rename-vmic")),
                                    p,
                                    Kind::Secondary,
                                    true,
                                    Some("sparkles"),
                                    Some("Name as 'WinGlide Mic'"),
                                )
                                .on_click(move |_, _, cx| match provision_named_control_panel_mic(&pnm) {
                                    Ok(lbl) => {
                                        send_cmd(cx, MeshCommand::RefreshAudioInventory);
                                        notify(cx, Tone::Ok, format!("Naming virtual mic '{lbl}'…"));
                                    }
                                    Err(e) => notify(cx, Tone::Err, e),
                                }),
                            )
                        })
                        .when_some(vmic_id.filter(|_| !vmic_is_def), |d, ep_id| {
                            d.child(
                                button(
                                    sid(format!("{id_prefix}-sel-vmic")),
                                    p,
                                    Kind::Secondary,
                                    true,
                                    Some("check"),
                                    Some("Select in Windows"),
                                )
                                .on_click(move |_, _, cx| {
                                    send_cmd(cx, MeshCommand::SetWindowsDefaultMic(ep_id.clone()));
                                    notify(cx, Tone::Ok, "Selected shared mic in Windows Sound");
                                }),
                            )
                        })
                        .child(
                            button(
                                sid(format!("{id_prefix}-open-cpl")),
                                p,
                                Kind::Ghost,
                                true,
                                Some("external-link"),
                                Some("Sound Panel"),
                            )
                            .on_click(|_, _, _| open_sound_control_panel_recording()),
                        )
                        .when(helpers_cleanup::audio_inventory_has_vbcable(&snap.audio_inventory), |d| {
                            d.child(
                                button(
                                    sid(format!("{id_prefix}-uninstall-vmic")),
                                    p,
                                    Kind::Ghost,
                                    true,
                                    Some("trash"),
                                    Some("Uninstall Mic"),
                                )
                                .on_click(|_, _, cx| {
                                    start_helper_uninstall(cx, HelperScope::virtual_mic());
                                }),
                            )
                        }),
                ),
        )
        .child(
            // Full-width 3-column icon segmented bar: recessed track + crisp elevated active pill
            div()
                .w_full()
                .p(px(3.))
                .rounded(px(9.))
                .bg(p.code)
                .border_1()
                .border_color(p.line)
                .flex()
                .flex_row()
                .gap(px(3.))
                .child(
                    div()
                        .id(sid(format!("{id_prefix}-mic-off")))
                        .cursor_pointer()
                        .flex_none()
                        .w(px(74.))
                        .h(px(30.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(if is_off {
                            pp.line2
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .font_weight(if is_off {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_off { pp.text } else { pp.text3 })
                        .when(is_off, |d| d.bg(active_tab_bg).shadow_sm())
                        .hover(move |s| s.text_color(pp.text))
                        .child(icon(
                            "mic-off",
                            13.5,
                            if is_off { pp.text } else { pp.text3 },
                        ))
                        .child("Off")
                        .on_click(move |_, _, cx| {
                            update_cfg(cx, |c| c.mic_share_mode = MicShareMode::Off);
                            if !pid_off.is_empty() {
                                send_cmd(
                                    cx,
                                    MeshCommand::RequestRemoteMic {
                                        peer_id: pid_off.clone(),
                                        mode: MicShareMode::Off,
                                    },
                                );
                            }
                            notify(cx, Tone::Neutral, "Microphone sharing turned off");
                        }),
                )
                .child(
                    div()
                        .id(sid(format!("{id_prefix}-mic-send")))
                        .cursor_pointer()
                        .flex_1()
                        .min_w(px(0.))
                        .h(px(30.))
                        .px(px(12.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(if is_send {
                            pp.line2
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .font_weight(if is_send {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_send { pp.text } else { pp.text3 })
                        .when(is_send, |d| d.bg(active_tab_bg).shadow_sm())
                        .hover(move |s| s.text_color(pp.text))
                        .child(icon(
                            "mic",
                            13.5,
                            if is_send { pp.green } else { pp.text3 },
                        ))
                        .child("Send My Mic")
                        .child(icon(
                            "arrow-right",
                            13.,
                            if is_send { pp.accent_text } else { pp.text3 },
                        ))
                        .child(div().truncate().child(short_peer.clone()))
                        .on_click(move |_, _, cx| {
                            if !pid_send.is_empty() {
                                send_cmd(
                                    cx,
                                    MeshCommand::RequestRemoteMic {
                                        peer_id: pid_send.clone(),
                                        mode: MicShareMode::Off,
                                    },
                                );
                            }
                            update_cfg(cx, |c| c.mic_share_mode = MicShareMode::AlwaysStream);
                            notify(cx, Tone::Ok, format!("Sending this laptop's mic to {pnm_send}"));
                        }),
                )
                .child(
                    div()
                        .id(sid(format!("{id_prefix}-mic-recv")))
                        .cursor_pointer()
                        .flex_1()
                        .min_w(px(0.))
                        .h(px(30.))
                        .px(px(12.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(if is_recv {
                            pp.line2
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .font_weight(if is_recv {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_recv { pp.text } else { pp.text3 })
                        .when(is_recv, |d| d.bg(active_tab_bg).shadow_sm())
                        .hover(move |s| s.text_color(pp.text))
                        .child(icon(
                            "headphones",
                            13.5,
                            if is_recv { pp.accent_text } else { pp.text3 },
                        ))
                        .child(div().truncate().child(format!("Use {short_peer}'s Mic")))
                        .on_click(move |_, _, cx| {
                            update_cfg(cx, |c| {
                                c.mic_share_mode = MicShareMode::Off;
                                c.allow_remote_mic = true;
                            });
                            if !pid_recv.is_empty() {
                                send_cmd(
                                    cx,
                                    MeshCommand::RequestRemoteMic {
                                        peer_id: pid_recv.clone(),
                                        mode: MicShareMode::AlwaysStream,
                                    },
                                );
                                notify(cx, Tone::Ok, format!("Using {pnm_recv}'s mic on this laptop"));
                            }
                        }),
                ),
        )
        .child(mic_picker)
        .child(
            // Smooth full-width live microphone level bar (unified 6px track in 38px strip)
            div()
                .h(px(38.))
                .px(px(12.))
                .rounded(px(9.))
                .bg(p.surface2)
                .border_1()
                .border_color(p.line)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(icon(
                    "audio-lines",
                    14.5,
                    if level_pct > 2 { p.green } else { p.text3 },
                ))
                .child(
                    div()
                        .flex_1()
                        .h(px(6.))
                        .rounded_full()
                        .bg(p.code)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative((level_pct as f32 / 100.0).clamp(0.0, 1.0)))
                                .rounded_full()
                                .bg(if level_pct > 75 { p.accent } else { p.green }),
                        ),
                )
                .child(
                    div()
                        .w(px(38.))
                        .flex()
                        .justify_end()
                        .font_family(MONO)
                        .text_size(px(11.5))
                        .text_color(p.text2)
                        .child(format!("{level_pct}%")),
                ),
        )
}

// =========================================================================
// Shared Native Windows 11 Webcam Card (720p30 On-Demand Virtual Camera)
// =========================================================================

fn shared_camera_card(
    p: &Pal,
    snap: &MeshSnapshot,
    id_prefix: &str,
    open_menu: Option<&str>,
) -> Div {
    let peer_entry = snap
        .config
        .peers
        .iter()
        .find(|pr| {
            snap.peer_status
                .get(&pr.id)
                .is_some_and(|s| s.connected_out || s.connected_in)
        })
        .or_else(|| snap.config.peers.first());

    let peer_name = peer_entry
        .map(|pr| pr.display_name().to_string())
        .unwrap_or_else(|| "Other Laptop".into());
    let peer_id = peer_entry.map(|pr| pr.id.clone()).unwrap_or_default();
    let short_peer = clean_short_peer(&peer_name, 22);
    let active_tab_bg = if p.dark { p.surface2 } else { p.surface };

    let current_choice = if snap.config.cam_share_mode == CamShareMode::OnDemand {
        "send_mine"
    } else if snap.config.cam_receive_from_peer.is_some() || snap.cam_vcam_active {
        "use_remote"
    } else {
        "off"
    };

    let is_off = current_choice == "off";
    let is_send = current_choice == "send_mine";
    let is_recv = current_choice == "use_remote";
    let vcam_reg = snap.camera_inventory.vcam_registered;
    let cam_count = snap.camera_inventory.devices.len();
    let fps_val = (snap.cam_tx_fps_x10 as f32 / 10.0).round() as u32;

    let badge_el: Option<Div> = if snap.cam_tx_active {
        let lbl = if fps_val > 0 {
            format!("Live · 720p · {fps_val} fps")
        } else {
            "Live · 720p · LED On".to_string()
        };
        Some(pill(p, Tone::Ok, lbl, true))
    } else if snap.cam_rx_active {
        Some(pill(p, Tone::Ok, "Receiving · 720p", true))
    } else if snap.cam_vcam_active {
        Some(pill(p, Tone::Ok, "Virtual Camera Ready", true))
    } else if is_send {
        Some(pill(p, Tone::Info, "On-Demand · LED Off", false))
    } else if vcam_reg {
        Some(pill(p, Tone::Neutral, "Driver Ready", false))
    } else {
        None
    };

    let status_el: AnyElement = if !snap.cam_error.is_empty() {
        div()
            .text_size(px(12.5))
            .text_color(p.amber)
            .child(snap.cam_error.clone())
            .into_any_element()
    } else {
        match current_choice {
            "send_mine" => {
                let src_name = if !snap.cam_tx_device.is_empty() {
                    snap.cam_tx_device.as_str()
                } else if snap.config.cam_input_source != "default" {
                    snap.config.cam_input_source.as_str()
                } else {
                    snap.camera_inventory
                        .devices
                        .first()
                        .map(|d| d.friendly_name.as_str())
                        .unwrap_or("This Laptop's Camera")
                };
                if snap.cam_tx_active {
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(5.))
                        .text_size(px(12.5))
                        .text_color(p.text3)
                        .child(format!("Streaming '{src_name}' at 720p30"))
                        .child(icon("arrow-right", 12.5, p.accent_text))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text2)
                                .child(peer_name.clone()),
                        )
                        .into_any_element()
                } else {
                    muted(
                        p,
                        format!(
                            "Standby (LED off) — '{src_name}' wakes automatically when an app on {peer_name} opens WinGlide Camera"
                        ),
                    )
                    .into_any_element()
                }
            }
            "use_remote" => {
                let txt = if !vcam_reg {
                    format!(
                        "Click 'Enable Virtual Camera' once so Zoom, Teams, Meet & Camera can see {peer_name}'s webcam"
                    )
                } else if snap.cam_rx_active {
                    format!(
                        "Live 720p stream from {peer_name} inside \"{}\"",
                        if snap.cam_vcam_name.is_empty() {
                            "WinGlide Camera"
                        } else {
                            snap.cam_vcam_name.as_str()
                        }
                    )
                } else if snap.cam_vcam_active {
                    format!(
                        "\"{}\" is ready — pick it in Zoom, Teams, Meet, Chrome or Windows Camera (sender LED turns on only while open)",
                        snap.cam_vcam_name
                    )
                } else {
                    format!("Starting native Windows 11 virtual camera for {peer_name}…")
                };
                muted(p, txt).into_any_element()
            }
            _ => {
                let extra = if cam_count == 0 {
                    "No local camera detected — you can still use the other laptop's camera"
                        .to_string()
                } else {
                    format!(
                        "Off — share a camera at 720p30 on demand (LED stays off until an app opens it · {cam_count} local camera{} found)",
                        if cam_count == 1 { "" } else { "s" }
                    )
                };
                muted(p, extra).into_any_element()
            }
        }
    };

    let (strip_dot, strip_ic, strip_text, strip_right) = if snap.cam_tx_active {
        let dev = if snap.cam_tx_device.is_empty() {
            "Physical Webcam".to_string()
        } else {
            snap.cam_tx_device.clone()
        };
        (
            p.green,
            "webcam",
            format!("Camera LED On · Sending {dev}"),
            format!("720p · {} fps", fps_val.max(1)),
        )
    } else if snap.cam_rx_active {
        (
            p.green,
            "video",
            format!(
                "Receiving live video in \"{}\"",
                if snap.cam_vcam_name.is_empty() {
                    "WinGlide Camera"
                } else {
                    snap.cam_vcam_name.as_str()
                }
            ),
            "720p · Live".to_string(),
        )
    } else if snap.cam_vcam_active {
        (
            p.accent_text,
            "video",
            format!("Virtual camera exposed: \"{}\"", snap.cam_vcam_name),
            "Standby · Idle".to_string(),
        )
    } else if is_send {
        let dev = if snap.config.cam_input_source != "default" {
            snap.config.cam_input_source.clone()
        } else {
            snap.camera_inventory
                .devices
                .first()
                .map(|d| d.friendly_name.clone())
                .unwrap_or_else(|| "Default Webcam".into())
        };
        (
            p.accent_text,
            "webcam",
            format!("Ready on demand · {dev}"),
            "LED Off".to_string(),
        )
    } else {
        (
            p.text3,
            "webcam-off",
            if vcam_reg {
                "Native Windows 11 virtual camera driver registered".to_string()
            } else {
                "One-time setup required on the laptop that receives the shared camera".to_string()
            },
            "720p · 30 fps".to_string(),
        )
    };

    let pid_off = peer_id.clone();
    let pid_send = peer_id.clone();
    let pnm_send = peer_name.clone();
    let pid_recv = peer_id.clone();
    let pnm_recv = peer_name.clone();
    let pp = *p;

    let remote_cam_diag = if is_recv {
        snap.peer_diags.get(&peer_id).filter(|d| !d.cameras.is_empty())
    } else {
        None
    };
    let cam_picker = if let Some(rd) = remote_cam_diag {
        let cur_val = if rd.cam_input_source.is_empty() {
            "default".to_string()
        } else {
            rd.cam_input_source.clone()
        };
        let first_c = rd
            .cameras
            .first()
            .map(|s| s.as_str())
            .unwrap_or("Default Webcam");
        let mut choices = vec![DeviceChoice {
            value: "default".into(),
            label: format!("{peer_name} Default ({first_c})"),
            badge: Some("Auto".into()),
        }];
        for (idx, dev) in rd.cameras.iter().enumerate() {
            choices.push(DeviceChoice {
                value: dev.clone(),
                label: dev.clone(),
                badge: if idx == 0 { Some("Primary".into()) } else { None },
            });
        }
        let disp = if cur_val == "default" {
            format!("{short_peer} Default · {first_c}")
        } else {
            cur_val.clone()
        };
        let pid_set = peer_id.clone();
        let pnm_set = peer_name.clone();
        device_picker_row(
            p,
            &format!("{id_prefix}-cam-dev"),
            open_menu,
            "webcam",
            format!("{short_peer} Cam"),
            &cur_val,
            disp,
            choices,
            Rc::new(move |val, cx| {
                send_cmd(
                    cx,
                    MeshCommand::SetPeerDevice {
                        peer_id: pid_set.clone(),
                        kind: "cam".into(),
                        device: val.clone(),
                    },
                );
                notify(cx, Tone::Ok, format!("Switched {pnm_set}'s webcam to {val}"));
            }),
            Rc::new(|cx| {
                send_cmd(cx, MeshCommand::RefreshCameraInventory);
                notify(cx, Tone::Info, "Refreshed webcam devices");
            }),
        )
    } else {
        let first_cam = snap
            .camera_inventory
            .devices
            .first()
            .map(|d| d.friendly_name.as_str())
            .unwrap_or("No camera detected");
        let mut cam_choices: Vec<DeviceChoice> = vec![DeviceChoice {
            value: "default".into(),
            label: format!("Default Camera ({first_cam})"),
            badge: Some("Auto".into()),
        }];
        for (idx, dev) in snap.camera_inventory.devices.iter().enumerate() {
            cam_choices.push(DeviceChoice {
                value: dev.friendly_name.clone(),
                label: dev.friendly_name.clone(),
                badge: if idx == 0 { Some("Primary".into()) } else { None },
            });
        }
        if snap.config.cam_input_source != "default"
            && !cam_choices
                .iter()
                .any(|c| c.value == snap.config.cam_input_source)
        {
            cam_choices.push(DeviceChoice {
                value: snap.config.cam_input_source.clone(),
                label: snap.config.cam_input_source.clone(),
                badge: Some("Unplugged".into()),
            });
        }
        let cam_selected_display = if snap.config.cam_input_source == "default" {
            format!("Default Camera · {first_cam}")
        } else {
            snap.config.cam_input_source.clone()
        };
        device_picker_row(
            p,
            &format!("{id_prefix}-cam-dev"),
            open_menu,
            "webcam",
            "Camera to Share".into(),
            &snap.config.cam_input_source,
            cam_selected_display,
            cam_choices,
            Rc::new(|val, cx| {
                let lbl = if val == "default" {
                    "Default Camera".to_string()
                } else {
                    val.clone()
                };
                update_cfg(cx, move |c| c.cam_input_source = val.clone());
                notify(cx, Tone::Ok, format!("Shared webcam set to {lbl}"));
            }),
            Rc::new(|cx| {
                send_cmd(cx, MeshCommand::RefreshCameraInventory);
                notify(cx, Tone::Info, "Refreshed webcam devices");
            }),
        )
    };

    cardbox(p)
        .p(px(18.))
        .gap(px(12.))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(220.))
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.))
                                .child(h2(p, "Shared Webcam"))
                                .when_some(badge_el, |d, b| d.child(b)),
                        )
                        .child(status_el),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .when(!vcam_reg, |d| {
                            d.child(
                                button(
                                    sid(format!("{id_prefix}-reg-vcam")),
                                    p,
                                    Kind::Secondary,
                                    true,
                                    Some("shield-check"),
                                    Some("Enable Virtual Camera"),
                                )
                                .on_click(|_, _, cx| match run_vcam_register_elevated() {
                                    Ok(()) => {
                                        send_cmd(cx, MeshCommand::RefreshCameraInventory);
                                        notify(
                                            cx,
                                            Tone::Ok,
                                            "Approve the Windows prompt to register WinGlide Camera, then click Refresh",
                                        );
                                    }
                                    Err(e) => notify(cx, Tone::Err, e),
                                }),
                            )
                            .child(
                                button(
                                    sid(format!("{id_prefix}-refresh-cam")),
                                    p,
                                    Kind::Ghost,
                                    true,
                                    Some("refresh-cw"),
                                    Some("Refresh"),
                                )
                                .on_click(|_, _, cx| {
                                    send_cmd(cx, MeshCommand::RefreshCameraInventory);
                                    notify(cx, Tone::Info, "Refreshed webcam devices & virtual camera status");
                                }),
                            )
                        })
                        .when(vcam_reg, |d| {
                            d.child(
                                button(
                                    sid(format!("{id_prefix}-open-cam-app")),
                                    p,
                                    Kind::Ghost,
                                    true,
                                    Some("external-link"),
                                    Some("Camera App"),
                                )
                                .on_click(|_, _, _| open_windows_camera_app()),
                            )
                            .child(
                                button(
                                    sid(format!("{id_prefix}-uninstall-vcam")),
                                    p,
                                    Kind::Ghost,
                                    true,
                                    Some("trash"),
                                    Some("Uninstall Cam"),
                                )
                                .on_click(|_, _, cx| {
                                    start_helper_uninstall(cx, HelperScope::virtual_cam());
                                }),
                            )
                        }),
                ),
        )
        .child(
            div()
                .w_full()
                .p(px(3.))
                .rounded(px(9.))
                .bg(p.code)
                .border_1()
                .border_color(p.line)
                .flex()
                .flex_row()
                .gap(px(3.))
                .child(
                    div()
                        .id(sid(format!("{id_prefix}-cam-off")))
                        .cursor_pointer()
                        .flex_none()
                        .w(px(74.))
                        .h(px(30.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(if is_off {
                            pp.line2
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .font_weight(if is_off {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_off { pp.text } else { pp.text3 })
                        .when(is_off, |d| d.bg(active_tab_bg).shadow_sm())
                        .hover(move |s| s.text_color(pp.text))
                        .child(icon(
                            "webcam-off",
                            13.5,
                            if is_off { pp.text } else { pp.text3 },
                        ))
                        .child("Off")
                        .on_click(move |_, _, cx| {
                            send_cmd(
                                cx,
                                MeshCommand::OfferLocalCam {
                                    peer_id: pid_off.clone(),
                                    enable: false,
                                },
                            );
                            notify(cx, Tone::Neutral, "Webcam sharing turned off");
                        }),
                )
                .child(
                    div()
                        .id(sid(format!("{id_prefix}-cam-send")))
                        .cursor_pointer()
                        .flex_1()
                        .min_w(px(0.))
                        .h(px(30.))
                        .px(px(12.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(if is_send {
                            pp.line2
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .font_weight(if is_send {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_send { pp.text } else { pp.text3 })
                        .when(is_send, |d| d.bg(active_tab_bg).shadow_sm())
                        .hover(move |s| s.text_color(pp.text))
                        .child(icon(
                            "webcam",
                            13.5,
                            if is_send { pp.green } else { pp.text3 },
                        ))
                        .child("Send My Camera")
                        .child(icon(
                            "arrow-right",
                            13.,
                            if is_send { pp.accent_text } else { pp.text3 },
                        ))
                        .child(div().truncate().child(short_peer.clone()))
                        .on_click(move |_, _, cx| {
                            send_cmd(
                                cx,
                                MeshCommand::OfferLocalCam {
                                    peer_id: pid_send.clone(),
                                    enable: true,
                                },
                            );
                            notify(
                                cx,
                                Tone::Ok,
                                format!(
                                    "Sharing this laptop's camera to {pnm_send} on demand (LED stays off until opened)"
                                ),
                            );
                        }),
                )
                .child(
                    div()
                        .id(sid(format!("{id_prefix}-cam-recv")))
                        .cursor_pointer()
                        .flex_1()
                        .min_w(px(0.))
                        .h(px(30.))
                        .px(px(12.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(if is_recv {
                            pp.line2
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .font_weight(if is_recv {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_recv { pp.text } else { pp.text3 })
                        .when(is_recv, |d| d.bg(active_tab_bg).shadow_sm())
                        .hover(move |s| s.text_color(pp.text))
                        .child(icon(
                            "video",
                            13.5,
                            if is_recv { pp.accent_text } else { pp.text3 },
                        ))
                        .child(div().truncate().child(format!("Use {short_peer}'s Camera")))
                        .on_click(move |_, _, cx| {
                            if !pid_recv.is_empty() {
                                send_cmd(
                                    cx,
                                    MeshCommand::RequestRemoteCam {
                                        peer_id: pid_recv.clone(),
                                        enable: true,
                                    },
                                );
                                notify(
                                    cx,
                                    Tone::Ok,
                                    format!("Exposing \"WinGlide Camera ({pnm_recv})\" on this laptop"),
                                );
                            }
                        }),
                ),
        )
        .child(cam_picker)
        .child(
            div()
                .h(px(38.))
                .px(px(12.))
                .rounded(px(9.))
                .bg(p.surface2)
                .border_1()
                .border_color(p.line)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(9.))
                .child(dot(strip_dot))
                .child(icon(strip_ic, 14., strip_dot))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(12.))
                        .text_color(p.text2)
                        .truncate()
                        .child(strip_text),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(MONO)
                        .text_size(px(11.5))
                        .text_color(p.text3)
                        .child(strip_right),
                ),
        )
}

// =========================================================================
// Shared Attached Speaker Card (48 kHz Stereo WASAPI Process Loopback)
// =========================================================================

fn shared_speaker_card(
    p: &Pal,
    snap: &MeshSnapshot,
    id_prefix: &str,
    open_menu: Option<&str>,
) -> Div {
    let peer_entry = snap
        .config
        .peers
        .iter()
        .find(|pr| {
            snap.peer_status
                .get(&pr.id)
                .is_some_and(|s| s.connected_out || s.connected_in)
        })
        .or_else(|| snap.config.peers.first());

    let peer_name = peer_entry
        .map(|pr| pr.display_name().to_string())
        .unwrap_or_else(|| "Other Laptop".into());
    let peer_id = peer_entry.map(|pr| pr.id.clone()).unwrap_or_default();
    let short_peer = clean_short_peer(&peer_name, 22);
    let active_tab_bg = if p.dark { p.surface2 } else { p.surface };

    let current_choice = if snap.config.speaker_share_mode == SpeakerShareMode::StreamToPeer
        || snap.speaker_tx_active
    {
        "use_remote"
    } else if snap.config.speaker_receive_from_peer.is_some() || snap.speaker_rx_active {
        "share_mine"
    } else {
        "off"
    };

    let is_off = current_choice == "off";
    let is_share = current_choice == "share_mine";
    let is_use = current_choice == "use_remote";

    let level_pct = if snap.speaker_tx_active {
        snap.speaker_tx_level.min(100)
    } else if snap.speaker_rx_active {
        snap.speaker_rx_level.min(100)
    } else {
        0
    };

    let peer_not_streaming = is_share
        && snap
            .peer_diags
            .get(&peer_id)
            .is_some_and(|d| !d.speaker_tx_active);

    let badge_el: Option<Div> = if is_share {
        if peer_not_streaming {
            Some(pill(p, Tone::Warn, "Waiting for Peer", true))
        } else {
            Some(pill(
                p,
                Tone::Ok,
                if snap.speaker_rx_active {
                    "Playing · 48 kHz Stereo"
                } else {
                    "Ready · Attached Speaker"
                },
                snap.speaker_rx_active,
            ))
        }
    } else if is_use {
        Some(pill(
            p,
            Tone::Info,
            if snap.speaker_tx_local_muted {
                "Streaming · Local Muted"
            } else {
                "Streaming · 48 kHz Stereo"
            },
            snap.speaker_tx_active,
        ))
    } else {
        None
    };

    let sink_name = if !snap.speaker_rx_sink.is_empty() {
        snap.speaker_rx_sink.as_str()
    } else if snap.config.speaker_output_target != "default" {
        snap.config.speaker_output_target.as_str()
    } else if !snap.audio_inventory.default_speaker_name.is_empty() {
        snap.audio_inventory.default_speaker_name.as_str()
    } else {
        "This Laptop's Speaker"
    };

    let status_el: AnyElement = if !snap.speaker_error.is_empty() {
        div()
            .text_size(px(12.5))
            .text_color(p.amber)
            .child(snap.speaker_error.clone())
            .into_any_element()
    } else {
        match current_choice {
            "share_mine" if peer_not_streaming => div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .text_size(px(12.5))
                .text_color(p.amber)
                .child(format!(
                    "{peer_name}'s speaker stream is currently off — click Resume to play {peer_name}'s audio on {sink_name}"
                ))
                .into_any_element(),
            "share_mine" => div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .text_size(px(12.5))
                .text_color(p.text3)
                .child(format!("Playing {peer_name}'s audio"))
                .child(icon("arrow-right", 12.5, p.accent_text))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text2)
                        .child(sink_name.to_string()),
                )
                .into_any_element(),
            "use_remote" => div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .text_size(px(12.5))
                .text_color(p.text3)
                .child("Streaming all Windows sound")
                .child(icon("arrow-right", 12.5, p.accent_text))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text2)
                        .child(format!("{peer_name}'s speaker")),
                )
                .when(snap.speaker_tx_local_muted, |d| {
                    d.child("· local speaker muted")
                })
                .into_any_element(),
            _ => muted(
                p,
                format!(
                    "Off — play the other laptop's audio through an attached speaker ({sink_name} · 48 kHz Stereo)"
                ),
            )
            .into_any_element(),
        }
    };

    let pid_off = peer_id.clone();
    let pid_share = peer_id.clone();
    let pnm_share = peer_name.clone();
    let pid_use = peer_id.clone();
    let pnm_use = peer_name.clone();
    let cur_gain = snap.config.speaker_rx_gain_pct.to_string();
    let pp = *p;

    let remote_spk_diag = if is_use {
        snap.peer_diags
            .get(&peer_id)
            .filter(|d| !d.physical_speakers.is_empty())
    } else {
        None
    };
    let spk_picker = if let Some(rd) = remote_spk_diag {
        let cur_val = if rd.speaker_output_target.is_empty() {
            "default".to_string()
        } else {
            rd.speaker_output_target.clone()
        };
        let def_s = if !rd.default_speaker_name.is_empty() {
            rd.default_speaker_name.as_str()
        } else if !rd.speaker_rx_sink.is_empty() {
            rd.speaker_rx_sink.as_str()
        } else {
            rd.physical_speakers
                .first()
                .map(|s| s.as_str())
                .unwrap_or("System Default")
        };
        let mut choices = vec![DeviceChoice {
            value: "default".into(),
            label: format!("{peer_name} Default ({def_s})"),
            badge: Some("Auto".into()),
        }];
        for dev in &rd.physical_speakers {
            choices.push(DeviceChoice {
                value: dev.clone(),
                label: dev.clone(),
                badge: device_badge(dev, dev == def_s),
            });
        }
        let disp = if cur_val == "default" {
            format!("{short_peer} Default · {def_s}")
        } else {
            cur_val.clone()
        };
        let pid_set = peer_id.clone();
        let pnm_set = peer_name.clone();
        device_picker_row(
            p,
            &format!("{id_prefix}-spk-dev"),
            open_menu,
            "speaker",
            format!("{short_peer} Speaker"),
            &cur_val,
            disp,
            choices,
            Rc::new(move |val, cx| {
                send_cmd(
                    cx,
                    MeshCommand::SetPeerDevice {
                        peer_id: pid_set.clone(),
                        kind: "speaker".into(),
                        device: val.clone(),
                    },
                );
                notify(
                    cx,
                    Tone::Ok,
                    format!("Switched {pnm_set}'s output speaker to {val}"),
                );
            }),
            Rc::new(|cx| {
                send_cmd(cx, MeshCommand::RefreshAudioInventory);
                notify(cx, Tone::Info, "Refreshed attached speakers");
            }),
        )
    } else {
        let def_spk = if !snap.audio_inventory.default_speaker_name.is_empty() {
            snap.audio_inventory.default_speaker_name.as_str()
        } else {
            snap.audio_inventory
                .physical_speakers
                .first()
                .map(|s| s.as_str())
                .unwrap_or("System Default")
        };
        let mut spk_choices: Vec<DeviceChoice> = vec![DeviceChoice {
            value: "default".into(),
            label: format!("Windows Default ({def_spk})"),
            badge: Some("Auto".into()),
        }];
        for dev in &snap.audio_inventory.physical_speakers {
            spk_choices.push(DeviceChoice {
                value: dev.clone(),
                label: dev.clone(),
                badge: device_badge(dev, dev.as_str() == def_spk),
            });
        }
        if snap.config.speaker_output_target != "default"
            && !spk_choices
                .iter()
                .any(|c| c.value == snap.config.speaker_output_target)
        {
            spk_choices.push(DeviceChoice {
                value: snap.config.speaker_output_target.clone(),
                label: snap.config.speaker_output_target.clone(),
                badge: Some("Unplugged".into()),
            });
        }
        let spk_selected_display = if snap.config.speaker_output_target == "default" {
            format!("Windows Default · {def_spk}")
        } else {
            snap.config.speaker_output_target.clone()
        };
        device_picker_row(
            p,
            &format!("{id_prefix}-spk-dev"),
            open_menu,
            "speaker",
            "Output Speaker".into(),
            &snap.config.speaker_output_target,
            spk_selected_display,
            spk_choices,
            Rc::new(|val, cx| {
                let lbl = if val == "default" {
                    "Windows Default Speaker".to_string()
                } else {
                    val.clone()
                };
                update_cfg(cx, move |c| c.speaker_output_target = val.clone());
                notify(cx, Tone::Ok, format!("Output speaker switched to {lbl}"));
            }),
            Rc::new(|cx| {
                send_cmd(cx, MeshCommand::RefreshAudioInventory);
                notify(cx, Tone::Info, "Refreshed attached speakers");
            }),
        )
    };

    cardbox(p)
        .p(px(18.))
        .gap(px(12.))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(220.))
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.))
                                .child(h2(p, "Shared Speaker"))
                                .when_some(badge_el, |d, b| d.child(b)),
                        )
                        .child(status_el),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .when(peer_not_streaming && !peer_id.is_empty(), |d| {
                            let pid_res = peer_id.clone();
                            let pnm_res = peer_name.clone();
                            d.child(
                                button(
                                    sid(format!("{id_prefix}-spk-resume")),
                                    p,
                                    Kind::Primary,
                                    true,
                                    Some("refresh-cw"),
                                    Some("Resume"),
                                )
                                .on_click(move |_, _, cx| {
                                    send_cmd(
                                        cx,
                                        MeshCommand::ShareLocalSpeaker {
                                            peer_id: pid_res.clone(),
                                            enable: true,
                                        },
                                    );
                                    notify(
                                        cx,
                                        Tone::Ok,
                                        format!("Resuming {pnm_res}'s audio on this laptop's speaker…"),
                                    );
                                }),
                            )
                        })
                        .when(is_share, |d| {
                            d.child(seg_compact(
                                &format!("{id_prefix}-spk-gain"),
                                p,
                                &[("75", "75%"), ("100", "100%"), ("125", "125%")],
                                &cur_gain,
                                Rc::new(|v, cx| {
                                    let g = v.parse::<u16>().unwrap_or(100);
                                    update_cfg(cx, move |c| c.speaker_rx_gain_pct = g);
                                }),
                            ))
                        })
                        .child(
                            button(
                                sid(format!("{id_prefix}-open-spk-cpl")),
                                p,
                                Kind::Ghost,
                                true,
                                Some("external-link"),
                                Some("Sound Panel"),
                            )
                            .on_click(|_, _, _| open_sound_control_panel_playback()),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .p(px(3.))
                .rounded(px(9.))
                .bg(p.code)
                .border_1()
                .border_color(p.line)
                .flex()
                .flex_row()
                .gap(px(3.))
                .child(
                    div()
                        .id(sid(format!("{id_prefix}-spk-off")))
                        .cursor_pointer()
                        .flex_none()
                        .w(px(74.))
                        .h(px(30.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(if is_off {
                            pp.line2
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .font_weight(if is_off {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_off { pp.text } else { pp.text3 })
                        .when(is_off, |d| d.bg(active_tab_bg).shadow_sm())
                        .hover(move |s| s.text_color(pp.text))
                        .child(icon(
                            "volume-x",
                            13.5,
                            if is_off { pp.text } else { pp.text3 },
                        ))
                        .child("Off")
                        .on_click(move |_, _, cx| {
                            send_cmd(
                                cx,
                                MeshCommand::UseRemoteSpeaker {
                                    peer_id: pid_off.clone(),
                                    enable: false,
                                },
                            );
                            notify(cx, Tone::Neutral, "Speaker sharing turned off");
                        }),
                )
                .child(
                    div()
                        .id(sid(format!("{id_prefix}-spk-share")))
                        .cursor_pointer()
                        .flex_1()
                        .min_w(px(0.))
                        .h(px(30.))
                        .px(px(12.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(if is_share {
                            pp.line2
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .font_weight(if is_share {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_share { pp.text } else { pp.text3 })
                        .when(is_share, |d| d.bg(active_tab_bg).shadow_sm())
                        .hover(move |s| s.text_color(pp.text))
                        .child(icon(
                            "speaker",
                            13.5,
                            if is_share { pp.green } else { pp.text3 },
                        ))
                        .child(div().truncate().child(format!("Play {short_peer} Here")))
                        .on_click(move |_, _, cx| {
                            if !pid_share.is_empty() {
                                send_cmd(
                                    cx,
                                    MeshCommand::ShareLocalSpeaker {
                                        peer_id: pid_share.clone(),
                                        enable: true,
                                    },
                                );
                                notify(
                                    cx,
                                    Tone::Ok,
                                    format!("Playing {pnm_share}'s audio on this laptop's attached speaker"),
                                );
                            }
                        }),
                )
                .child(
                    div()
                        .id(sid(format!("{id_prefix}-spk-use")))
                        .cursor_pointer()
                        .flex_1()
                        .min_w(px(0.))
                        .h(px(30.))
                        .px(px(12.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(if is_use {
                            pp.line2
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .font_weight(if is_use {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_use { pp.text } else { pp.text3 })
                        .when(is_use, |d| d.bg(active_tab_bg).shadow_sm())
                        .hover(move |s| s.text_color(pp.text))
                        .child(icon(
                            "volume-2",
                            13.5,
                            if is_use { pp.accent_text } else { pp.text3 },
                        ))
                        .child(div().truncate().child(format!("Use {short_peer}'s Speaker")))
                        .on_click(move |_, _, cx| {
                            if !pid_use.is_empty() {
                                send_cmd(
                                    cx,
                                    MeshCommand::UseRemoteSpeaker {
                                        peer_id: pid_use.clone(),
                                        enable: true,
                                    },
                                );
                                notify(
                                    cx,
                                    Tone::Ok,
                                    format!("Streaming this laptop's audio to {pnm_use}'s speaker"),
                                );
                            }
                        }),
                ),
        )
        .child(spk_picker)
        .child(
            div()
                .h(px(38.))
                .px(px(12.))
                .rounded(px(9.))
                .bg(p.surface2)
                .border_1()
                .border_color(p.line)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(icon(
                    if is_off { "volume-x" } else { "volume-2" },
                    14.5,
                    if level_pct > 2 { p.green } else { p.text3 },
                ))
                .child(
                    div()
                        .flex_1()
                        .h(px(6.))
                        .rounded_full()
                        .bg(p.code)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative((level_pct as f32 / 100.0).clamp(0.0, 1.0)))
                                .rounded_full()
                                .bg(if level_pct > 75 { p.accent } else { p.green }),
                        ),
                )
                .child(
                    div()
                        .w(px(38.))
                        .flex()
                        .justify_end()
                        .font_family(MONO)
                        .text_size(px(11.5))
                        .text_color(p.text2)
                        .child(format!("{level_pct}%")),
                ),
        )
}

// =========================================================================
// Page 1: Overview (Simple, Scannable, Zero Clutter)
// =========================================================================

fn overview_page(p: &Pal, cx: &App) -> AnyElement {
    let snap = app(cx).snap.clone();
    let cfg = &snap.config;
    let paused = cfg.paused;

    let (hero_tone, hero_title, hero_sub) = if paused {
        (
            Tone::Warn,
            "Screen crossing is paused".to_string(),
            "Click Resume to move your mouse across laptops again.".to_string(),
        )
    } else if let Some(pid) = &snap.driving_peer {
        let name = cfg
            .peers
            .iter()
            .find(|x| &x.id == pid)
            .map(|x| x.display_name().to_string())
            .unwrap_or_else(|| "Other Laptop".into());
        (
            Tone::Accent,
            format!("Controlling {name}"),
            format!(
                "Move back across the edge or double-tap {} to return here.",
                trigger_vk_label(cfg.trigger_vk)
            ),
        )
    } else if let Some(pid) = &snap.driven_by_peer {
        let name = cfg
            .peers
            .iter()
            .find(|x| &x.id == pid)
            .map(|x| x.display_name().to_string())
            .unwrap_or_else(|| "Other Laptop".into());
        (
            Tone::Info,
            format!("Controlled by {name}"),
            "Move this laptop's own mouse anytime to take back local control immediately.".into(),
        )
    } else {
        (
            Tone::Ok,
            format!("Cursor is on {} (this laptop)", cfg.machine_name),
            "Move your mouse past an assigned screen edge — or drag any folder across the edge.".into(),
        )
    };

    let can_bring_home = snap.driving_peer.is_some() || snap.driven_by_peer.is_some();

    let header = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(h1(p, "My Desk"))
                .child(sub(
                    p,
                    "Move your mouse, keyboard, mic, speaker, webcam, and folders seamlessly across laptops.",
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .when(can_bring_home, |d| {
                    d.child(
                        button(
                            "btn-home",
                            p,
                            Kind::Secondary,
                            true,
                            Some("corner-down-left"),
                            Some("Bring Home"),
                        )
                        .on_click(|_, _, cx| send_cmd(cx, MeshCommand::BringInputHome)),
                    )
                })
                .child(
                    button(
                        "btn-reload-top",
                        p,
                        Kind::Secondary,
                        true,
                        Some("refresh-cw"),
                        Some("Reload"),
                    )
                    .on_click(|_, _, cx| {
                        notify(cx, Tone::Info, "Reloading WinGlide…");
                        send_cmd(cx, MeshCommand::ReloadAll);
                    }),
                )
                .child(
                    button(
                        "btn-pause",
                        p,
                        Kind::Secondary,
                        true,
                        Some(if paused { "play" } else { "pause" }),
                        Some(if paused { "Resume" } else { "Pause" }),
                    )
                    .on_click(move |_, _, cx| send_cmd(cx, MeshCommand::SetPaused(!paused))),
                )
                .child(
                    button(
                        "btn-pair-top",
                        p,
                        Kind::Primary,
                        true,
                        Some("plus"),
                        Some("Pair Laptop"),
                    )
                    .on_click(|_, _, cx| go(cx, Page::Pair)),
                ),
        );

    let status_banner = banner(
        p,
        hero_tone,
        if paused { "pause" } else { "sparkles" },
        &hero_title,
        &hero_sub,
    );

    let open_menu = app(cx).device_menu_open.clone();
    let desk_map = crate::canvas::spatial_layout_card(p, &snap, cx);
    let mic_quick = shared_mic_card(p, &snap, "ov", open_menu.as_deref());
    let spk_quick = shared_speaker_card(p, &snap, "ov", open_menu.as_deref());
    let cam_quick = shared_camera_card(p, &snap, "ov", open_menu.as_deref());
    let drop_hub = folder_drop_hub_card(p, &snap);
    let peers_section = paired_laptops_section(p, &snap);

    div()
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(header)
        .child(status_banner)
        .child(desk_map)
        .child(mic_quick)
        .child(spk_quick)
        .child(cam_quick)
        .child(drop_hub)
        .child(peers_section)
        .into_any_element()
}

fn folder_drop_hub_card(p: &Pal, snap: &MeshSnapshot) -> Div {
    let pp = *p;
    let default_peer_name = snap
        .config
        .peers
        .iter()
        .find(|pr| {
            snap.peer_status
                .get(&pr.id)
                .is_some_and(|s| s.connected_out)
        })
        .or_else(|| snap.config.peers.first())
        .map(|pr| pr.display_name().to_string())
        .unwrap_or_else(|| "other laptop".into());
    let default_peer_id = snap
        .config
        .peers
        .iter()
        .find(|pr| {
            snap.peer_status
                .get(&pr.id)
                .is_some_and(|s| s.connected_out)
        })
        .or_else(|| snap.config.peers.first())
        .map(|pr| pr.id.clone())
        .unwrap_or_default();
    let pid_drop = default_peer_id.clone();
    let pname_drop = default_peer_name.clone();
    let pid_pick = default_peer_id;
    let cur_dest = snap.config.beam_dest.as_str();

    let drop_zone = div()
        .id("folder-drop-zone")
        .mx(px(18.))
        .mt(px(12.))
        .mb(px(12.))
        .p(px(14.))
        .rounded(px(10.))
        .bg(p.code)
        .border_1()
        .border_color(p.line2)
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .drag_over::<ExternalPaths>(move |s, _, _, _| s.border_color(pp.accent).bg(pp.accent_soft))
        .on_drop(move |paths: &ExternalPaths, _win, cx| {
            let list = paths.paths().to_vec();
            if !list.is_empty() {
                send_cmd(
                    cx,
                    MeshCommand::BeamPaths {
                        peer_id: pid_drop.clone(),
                        paths: list,
                        is_clipboard: false,
                    },
                );
                notify(cx, Tone::Ok, format!("Sending to {pname_drop}…"));
            }
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .size(px(34.))
                        .rounded(px(8.))
                        .bg(p.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("folder-up", 17., p.accent_text)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .child("Drop files or folders here")
                                .child(icon("arrow-right", 13.5, p.accent_text))
                                .child(
                                    div()
                                        .text_color(p.accent_text)
                                        .child(default_peer_name.clone()),
                                ),
                        )
                        .child(muted(
                            p,
                            "Or simply drag any folder from Desktop / Explorer straight across your screen edge",
                        )),
                ),
        )
        .child(
            button(
                "btn-pick-folder-hub",
                p,
                Kind::Secondary,
                true,
                Some("folder"),
                Some("Choose Folder…"),
            )
            .on_click(move |_, _, cx| {
                let cmd_tx = cx.global::<crate::MeshGlobal>().0.cmd_tx.clone();
                let target_pid = pid_pick.clone();
                spawn_pick_folder_dialog(move |folder| {
                    let _ = cmd_tx.send(MeshCommand::BeamPaths {
                        peer_id: target_pid,
                        paths: vec![folder],
                        is_clipboard: false,
                    });
                });
            }),
        );

    let recent_rows: Vec<AnyElement> = snap
        .recent_transfers
        .iter()
        .take(3)
        .enumerate()
        .map(|(i, item)| {
            let path_open = item.primary_path.clone();
            let dir_icon = if item.sent_by_me {
                "arrow-up-right"
            } else {
                "arrow-down-left"
            };
            div()
                .px(px(18.))
                .py(px(8.))
                .border_t_1()
                .border_color(pp.line)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .child(icon(
                            if item.is_folder { "folder" } else { "file" },
                            14.,
                            pp.accent_text,
                        ))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(13.))
                                .child(item.title.clone()),
                        )
                        .child(pill_icon(
                            &pp,
                            if item.sent_by_me { Tone::Neutral } else { Tone::Ok },
                            dir_icon,
                            item.peer_name.clone(),
                        ))
                        .child(chip(&pp, format_bytes(item.total_bytes))),
                )
                .child(
                    button(
                        sid(format!("btn-open-rx-{i}")),
                        &pp,
                        Kind::Ghost,
                        true,
                        Some("external-link"),
                        Some("Show"),
                    )
                    .on_click(move |_, _, _| reveal_in_explorer(&path_open)),
                )
                .into_any_element()
        })
        .collect();

    cardbox(p)
        .child(
            div()
                .px(px(18.))
                .pt(px(14.))
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(h2(p, "Send Folders & Files"))
                .child(seg(
                    "beam-dest-seg",
                    p,
                    &[("desktop", "Save to Desktop"), ("downloads", "Downloads")],
                    cur_dest,
                    Rc::new(|v, cx| {
                        let d = BeamDest::from_str_lossy(&v);
                        update_cfg(cx, move |c| c.beam_dest = d);
                    }),
                )),
        )
        .child(drop_zone)
        .when_some(snap.active_beam.as_ref(), |d, bm| {
            let frac = if bm.total_bytes > 0 {
                (bm.done_bytes as f32 / bm.total_bytes as f32).clamp(0.0, 1.0)
            } else {
                1.0
            };
            d.child(
                div()
                    .mx(px(18.))
                    .mb(px(12.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(p.surface2)
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .text_size(px(12.5))
                            .child(format!(
                                "{} '{}'",
                                if bm.sending { "Sending" } else { "Receiving" },
                                bm.title
                            ))
                            .child(format!(
                                "{} / {}",
                                format_bytes(bm.done_bytes),
                                format_bytes(bm.total_bytes)
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(6.))
                            .rounded_full()
                            .bg(p.code)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(frac))
                                    .rounded_full()
                                    .bg(p.accent),
                            ),
                    ),
            )
        })
        .children(recent_rows)
}

fn paired_laptops_section(p: &Pal, snap: &MeshSnapshot) -> Div {
    let pp = *p;
    if snap.config.peers.is_empty() {
        return cardbox(p)
            .p(px(22.))
            .gap(px(10.))
            .items_start()
            .child(h2(p, "No Paired Laptops Yet"))
            .child(sub(
                p,
                "Open WinGlide on your other Windows laptop, click Pair Laptop, and enter the 6-digit code once.",
            ))
            .child(
                button(
                    "empty-pair-btn",
                    p,
                    Kind::Primary,
                    true,
                    Some("plus"),
                    Some("Pair First Laptop"),
                )
                .on_click(|_, _, cx| go(cx, Page::Pair)),
            );
    }

    let cards: Vec<AnyElement> = snap
        .config
        .peers
        .iter()
        .map(|peer| {
            let st = snap.peer_status.get(&peer.id).cloned().unwrap_or_default();
            let pid = peer.id.clone();
            let pid_side = peer.id.clone();
            let pid_mon = peer.id.clone();
            let pid_rm = peer.id.clone();
            let pid_sync = peer.id.clone();
            let pname_sync = peer.display_name().to_string();
            let pid_beam_drop = peer.id.clone();
            let pname_beam_drop = peer.display_name().to_string();
            let cur_side = peer.side.map(|s| s.as_str()).unwrap_or("off");
            let cur_mon_val = peer
                .source_monitor
                .map(|m| m.to_string())
                .unwrap_or_else(|| "all".into());
            let local_mon_count = snap.local_monitors.len();

            let badge_tone = if snap.driving_peer.as_deref() == Some(peer.id.as_str()) {
                Tone::Accent
            } else if st.connected_out && st.accepts_input {
                Tone::Ok
            } else if st.connected_out || st.connected_in {
                Tone::Info
            } else {
                Tone::Warn
            };

            cardbox(&pp)
                .id(sid(format!("peer-card-{pid}")))
                .drag_over::<ExternalPaths>(move |s, _, _, _| s.border_color(pp.accent).bg(pp.accent_soft))
                .on_drop(move |paths: &ExternalPaths, _win, cx| {
                    let list = paths.paths().to_vec();
                    if !list.is_empty() {
                        send_cmd(
                            cx,
                            MeshCommand::BeamPaths {
                                peer_id: pid_beam_drop.clone(),
                                paths: list,
                                is_clipboard: false,
                            },
                        );
                        notify(cx, Tone::Ok, format!("Sending to {pname_beam_drop}…"));
                    }
                })
                .child(
                    div()
                        .px(px(18.))
                        .py(px(13.))
                        .border_b_1()
                        .border_color(pp.line)
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .size(px(32.))
                                        .rounded(px(8.))
                                        .bg(pp.accent_soft)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pp.accent_text)
                                        .child(
                                            peer.display_name()
                                                .chars()
                                                .next()
                                                .unwrap_or('W')
                                                .to_uppercase()
                                                .to_string(),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(8.))
                                                .child(
                                                    div()
                                                        .text_size(px(14.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child(peer.display_name().to_string()),
                                                )
                                                .child(pill(&pp, badge_tone, st.status_text.clone(), true))
                                                .when_some(st.rtt_ms, |d, ms| {
                                                    d.child(chip(&pp, format!("{ms:.1} ms")))
                                                }),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_size(px(11.5))
                                                .text_color(pp.text3)
                                                .child(format!("{}:{}", peer.host, peer.port)),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .when(st.connected_out, |d| {
                                    d.child(
                                        button(
                                            sid(format!("sync-app-{pid}")),
                                            &pp,
                                            Kind::Secondary,
                                            true,
                                            Some("refresh-cw"),
                                            Some("Sync App"),
                                        )
                                        .on_click(move |_, _, cx| {
                                            send_cmd(
                                                cx,
                                                MeshCommand::PushUpdateToPeer(pid_sync.clone()),
                                            );
                                            notify(
                                                cx,
                                                Tone::Ok,
                                                format!(
                                                    "Sending WinGlide v{} to {}…",
                                                    env!("CARGO_PKG_VERSION"),
                                                    pname_sync
                                                ),
                                            );
                                        }),
                                    )
                                })
                                .child(
                                    button(
                                        sid(format!("rm-{pid}")),
                                        &pp,
                                        Kind::Danger,
                                        true,
                                        Some("trash"),
                                        Some("Remove"),
                                    )
                                    .on_click(move |_, _, cx| {
                                        send_cmd(cx, MeshCommand::RemovePeer(pid_rm.clone()));
                                        notify(cx, Tone::Neutral, "Removed laptop");
                                    }),
                                ),
                        ),
                )
                .child({
                    let mut field_rows = vec![
                        field(
                            &pp,
                            "Position on Desk",
                            Some("Which edge of your screen leads to that laptop"),
                            seg(
                                &format!("side-{pid}"),
                                &pp,
                                &[
                                    ("left", "Left"),
                                    ("right", "Right"),
                                    ("top", "Top"),
                                    ("bottom", "Bottom"),
                                    ("off", "Off"),
                                ],
                                cur_side,
                                Rc::new(move |val, cx| {
                                    let next_side = Side::from_str_opt(&val);
                                    send_cmd(
                                        cx,
                                        MeshCommand::AssignSide {
                                            peer_id: pid_side.clone(),
                                            side: next_side,
                                        },
                                    );
                                }),
                            ),
                        )
                        .into_any_element(),
                    ];
                    if local_mon_count > 1 || peer.source_monitor.is_some() {
                        let mut mon_choices: Vec<(String, String)> =
                            vec![("all".into(), "Any Outer Edge".into())];
                        for m_idx in
                            0..local_mon_count.max(peer.source_monitor.map(|i| i + 1).unwrap_or(1))
                        {
                            mon_choices.push((m_idx.to_string(), format!("Display {}", m_idx + 1)));
                        }
                        let mon_refs: Vec<(&str, &str)> = mon_choices
                            .iter()
                            .map(|(k, v)| (k.as_str(), v.as_str()))
                            .collect();
                        field_rows.push(
                            field(
                                &pp,
                                "Cross From Monitor",
                                None,
                                seg(
                                    &format!("mon-{pid}"),
                                    &pp,
                                    &mon_refs,
                                    &cur_mon_val,
                                    Rc::new(move |val, cx| {
                                        let parsed = val.parse::<usize>().ok();
                                        send_cmd(
                                            cx,
                                            MeshCommand::AssignPeerMonitor {
                                                peer_id: pid_mon.clone(),
                                                source_monitor: parsed,
                                            },
                                        );
                                    }),
                                ),
                            )
                            .into_any_element(),
                        );
                    }
                    rows(&pp, field_rows)
                })
                .into_any_element()
        })
        .collect();

    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(h2(p, &format!("Connected Laptops ({})", snap.config.peers.len())))
        .children(cards)
}

// =========================================================================
// Page 2: Pair Laptop
// =========================================================================

fn pair_page(p: &Pal, window: &mut Window, cx: &mut App) -> AnyElement {
    let snap = app(cx).snap.clone();
    let draft_host = app(cx).join_host.clone();
    let draft_port = app(cx).join_port.clone();
    let draft_pin = app(cx).join_pin.clone();
    let pp = *p;

    let host_in = text_input(
        window,
        cx,
        "join-host",
        &draft_host,
        "192.168.1.42",
        Rc::new(|v, cx| {
            cx.global_mut::<AppState>().join_host = v;
        }),
    );
    let port_in = text_input(
        window,
        cx,
        "join-port",
        &draft_port,
        "24840",
        Rc::new(|v, cx| {
            cx.global_mut::<AppState>().join_port = v;
        }),
    );
    let pin_in = text_input(
        window,
        cx,
        "join-pin",
        &draft_pin,
        "6-digit code (e.g. 482910)",
        Rc::new(|v, cx| {
            cx.global_mut::<AppState>().join_pin = v;
        }),
    );

    let host_card = cardbox(p)
        .flex_1()
        .min_w(px(330.))
        .p(px(20.))
        .gap(px(14.))
        .child(h2(p, "1. Show Code on This Laptop"))
        .child(muted(
            p,
            "Click Show Code here, then type those 6 digits on your other laptop.",
        ))
        .child(if let Some(code) = &snap.active_pair_code {
            let formatted = if code.pin.len() == 6 {
                format!("{} {}", &code.pin[0..3], &code.pin[3..6])
            } else {
                code.pin.clone()
            };
            div()
                .p(px(18.))
                .rounded(px(10.))
                .bg(p.surface2)
                .border_1()
                .border_color(p.accent)
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(34.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.accent_text)
                        .child(formatted),
                )
                .child(pill(
                    p,
                    Tone::Accent,
                    format!("Expires in {} s", code.seconds_left),
                    true,
                ))
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(12.))
                        .text_color(p.text3)
                        .child(format!("IP: {}:{}", snap.lan_ip, snap.bound_port)),
                )
                .child(
                    div()
                        .pt(px(4.))
                        .flex()
                        .flex_row()
                        .gap(px(8.))
                        .child(
                            button("pair-new", p, Kind::Secondary, true, Some("refresh-cw"), Some("New Code"))
                                .on_click(|_, _, cx| send_cmd(cx, MeshCommand::StartPairHost)),
                        )
                        .child(
                            button("pair-cancel", p, Kind::Ghost, true, Some("x"), Some("Cancel"))
                                .on_click(|_, _, cx| send_cmd(cx, MeshCommand::CancelPairHost)),
                        ),
                )
                .into_any_element()
        } else {
            let addr_copy = format!("{}:{}", snap.lan_ip, snap.bound_port);
            div()
                .flex_1()
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .p(px(13.))
                        .rounded(px(9.))
                        .bg(p.surface2)
                        .border_1()
                        .border_color(p.line)
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(muted(p, "This Laptop's Address"))
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(13.5))
                                        .text_color(p.text)
                                        .child(addr_copy.clone()),
                                ),
                        )
                        .child(
                            button("copy-my-ip", p, Kind::Secondary, true, None, Some("Copy"))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(addr_copy.clone()));
                                    notify(cx, Tone::Ok, "Copied address");
                                }),
                        ),
                )
                .child(
                    button(
                        "btn-show-code",
                        p,
                        Kind::Primary,
                        false,
                        Some("lock"),
                        Some("Show 6-Digit Code"),
                    )
                    .on_click(|_, _, cx| send_cmd(cx, MeshCommand::StartPairHost)),
                )
                .into_any_element()
        });

    let nearby_rows: Vec<AnyElement> = snap
        .nearby
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let h = n.host.clone();
            let prt = n.port.to_string();
            let has_code = n.pair_id.is_some();
            let radio_meta = if let Some(rssi) = n.rssi_dbm {
                let prox = BleNearbySighting::proximity_label(rssi);
                format!("{}:{} · {prox}", n.host, n.port)
            } else {
                format!("{}:{}", n.host, n.port)
            };
            div()
                .id(sid(format!("nb-{i}")))
                .cursor_pointer()
                .px(px(12.))
                .py(px(9.))
                .rounded(px(8.))
                .bg(pp.surface2)
                .border_1()
                .border_color(if has_code { pp.accent } else { pp.line })
                .hover(move |s| s.bg(pp.surface3))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(13.5))
                                .child(n.name.clone()),
                        )
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(pp.text3)
                                .child(radio_meta),
                        ),
                )
                .child(div().flex_none().child(if has_code {
                    pill(&pp, Tone::Accent, "Code Ready", true)
                } else {
                    pill(&pp, Tone::Info, "Nearby", true)
                }))
                .on_click(move |_, _, cx| {
                    let s = cx.global_mut::<AppState>();
                    s.join_host = h.clone();
                    s.join_port = prt.clone();
                    cx.refresh_windows();
                })
                .into_any_element()
        })
        .collect();

    let can_join = !draft_host.trim().is_empty()
        && draft_pin.trim().chars().filter(|c| c.is_ascii_digit()).count() == 6;

    let join_card = cardbox(p)
        .flex_1()
        .min_w(px(330.))
        .p(px(20.))
        .gap(px(12.))
        .child(h2(p, "2. Enter Another Laptop's Code"))
        .child(muted(
            p,
            "Click a nearby laptop below (or type its IP), then enter its 6-digit code.",
        ))
        .when(!nearby_rows.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(muted(p, "Nearby Laptops"))
                    .children(nearby_rows),
            )
        })
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(muted(p, "Laptop IP"))
                        .child(input_el(&host_in, true)),
                )
                .child(
                    div()
                        .w(px(92.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(muted(p, "Port"))
                        .child(input_el(&port_in, true)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(muted(p, "6-Digit Code"))
                .child(input_el(&pin_in, true)),
        )
        .child(if can_join {
            button(
                "btn-do-join",
                p,
                Kind::Primary,
                false,
                Some("check"),
                Some("Connect Laptop"),
            )
            .on_click(|_, _, cx| {
                let (host, port_s, raw_pin) = {
                    let s = app(cx);
                    (
                        s.join_host.trim().to_string(),
                        s.join_port.trim().to_string(),
                        s.join_pin.clone(),
                    )
                };
                let digits: String = raw_pin.chars().filter(|c| c.is_ascii_digit()).collect();
                let port: u16 = port_s.parse().unwrap_or(config::DEFAULT_PORT);
                cx.global_mut::<AppState>().join_pin.clear();
                send_cmd(cx, MeshCommand::JoinPair { host, port, pin: digits });
            })
            .into_any_element()
        } else {
            div()
                .id("btn-do-join-disabled")
                .cursor_default()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .h(px(32.))
                .px(px(14.))
                .rounded(px(7.))
                .bg(p.surface2)
                .border_1()
                .border_color(p.line)
                .text_color(p.text3)
                .text_size(px(BODY))
                .font_weight(FontWeight::MEDIUM)
                .child(icon("check", 14., p.text3))
                .child("Enter 6-Digit Code to Connect")
                .into_any_element()
        });

    div()
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(h1(p, "Pair a Laptop"))
                .child(sub(p, "Connect up to 3 Windows laptops over USB-C, Ethernet, Wi-Fi Direct, or Wi-Fi.")),
        )
        .when_some(snap.pair_notice.clone(), |d, (ok, msg)| {
            d.child(banner(
                p,
                if ok { Tone::Ok } else { Tone::Err },
                if ok { "circle-check" } else { "circle-alert" },
                if ok { "Connected" } else { "Could Not Connect" },
                &msg,
            ))
        })
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_stretch()
                .gap(px(16.))
                .child(host_card)
                .child(join_card),
        )
        .into_any_element()
}

// =========================================================================
// Page 3: Mouse & Mic (Simple Plain-English Controls)
// =========================================================================

fn crossing_page(p: &Pal, cx: &App) -> AnyElement {
    let snap = app(cx).snap.clone();
    let cfg = snap.config.clone();

    let res_str = match cfg.resistance_px {
        0 => "0",
        1..=80 => "60",
        81..=165 => "120",
        _ => "220",
    };
    let spd_str = if cfg.pointer_speed < 0.85 {
        "0.7"
    } else if cfg.pointer_speed < 1.18 {
        "1.0"
    } else if cfg.pointer_speed < 1.55 {
        "1.35"
    } else {
        "1.75"
    };

    let trig_opts: Vec<(&str, &str)> = TRIGGER_VK_CHOICES
        .iter()
        .take(3)
        .map(|(vk, lbl)| {
            let code = match *vk {
                0xA3 => "rctrl",
                0xA5 => "ralt",
                _ => "rshift",
            };
            (code, *lbl)
        })
        .collect();
    let cur_trig = match cfg.trigger_vk {
        0xA5 => "ralt",
        0xA1 => "rshift",
        _ => "rctrl",
    };

    let drag_on = cfg.block_while_dragging;
    let fs_on = cfg.hold_fullscreen;
    let cb_on = cfg.clipboard_sync;
    let glow_on = cfg.edge_glow;
    let dpi_on = cfg.dpi_aware_pointer;
    let spk_mute_on = cfg.speaker_mute_local;
    let peer_mic_on = cfg.allow_peer_start_mic.unwrap_or(false);
    let peer_cam_on = cfg.allow_peer_start_cam.unwrap_or(false);
    let spk_gain_str = cfg.speaker_rx_gain_pct.to_string();
    let open_menu = app(cx).device_menu_open.clone();

    div()
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(h1(p, "Mouse, Audio & Camera"))
                .child(sub(
                    p,
                    "Simple controls for cursor speed, screen edges, shared microphone, shared speaker, and shared webcam.",
                )),
        )
        .child(shared_mic_card(p, &snap, "pg", open_menu.as_deref()))
        .child(shared_speaker_card(p, &snap, "pg", open_menu.as_deref()))
        .child(shared_camera_card(p, &snap, "pg", open_menu.as_deref()))
        .child(
            cardbox(p).child(rows(
                p,
                vec![
                    field(
                        p,
                        "Mute Local Speaker While Streaming",
                        Some("Keeps this laptop's own speakers silent while using the other laptop's speaker (auto-restores on stop)"),
                        switch("sw-spk-mute", p, spk_mute_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.speaker_mute_local = !spk_mute_on);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Let Paired Laptops Turn On My Microphone",
                        Some("When off, another laptop can ask but this laptop's microphone stays off until you share it here"),
                        switch("sw-peer-mic", p, peer_mic_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.allow_peer_start_mic = Some(!peer_mic_on));
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Let Paired Laptops Turn On My Webcam",
                        Some("When off, another laptop can ask but this laptop's webcam stays off until you share it here"),
                        switch("sw-peer-cam", p, peer_cam_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.allow_peer_start_cam = Some(!peer_cam_on));
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Remote Speaker Volume",
                        Some("Adjust how loud the other laptop plays on this laptop's attached speaker"),
                        seg(
                            "spk-gain-select",
                            p,
                            &[("50", "50%"), ("75", "75%"), ("100", "100%"), ("125", "125%")],
                            &spk_gain_str,
                            Rc::new(|v, cx| {
                                let g = v.parse::<u16>().unwrap_or(100);
                                update_cfg(cx, move |c| c.speaker_rx_gain_pct = g);
                            }),
                        ),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Pointer Speed on Other Laptop",
                        Some("Adjust how fast your cursor moves on connected screens"),
                        seg(
                            "ptr-spd",
                            p,
                            &[
                                ("0.7", "Slow"),
                                ("1.0", "Normal"),
                                ("1.35", "Fast"),
                                ("1.75", "Faster"),
                            ],
                            spd_str,
                            Rc::new(|v, cx| {
                                let sp = v.parse::<f32>().unwrap_or(1.0);
                                update_cfg(cx, move |c| c.pointer_speed = sp);
                            }),
                        ),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Edge Crossing Feel",
                        Some("How gently or firmly you push the screen edge to switch laptops"),
                        seg(
                            "res-px",
                            p,
                            &[
                                ("0", "Instant"),
                                ("60", "Easy"),
                                ("120", "Normal"),
                                ("220", "Firm"),
                            ],
                            res_str,
                            Rc::new(|v, cx| {
                                let px_val = v.parse::<u32>().unwrap_or(120);
                                update_cfg(cx, move |c| c.resistance_px = px_val);
                            }),
                        ),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Match Screen Scaling (DPI)",
                        Some("Keeps cursor speed smooth between 100%, 150%, and 200% screens"),
                        switch("sw-dpi-match", p, dpi_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.dpi_aware_pointer = !dpi_on);
                        }),
                    )
                    .into_any_element(),
                ],
            )),
        )
        .child(
            cardbox(p).child(rows(
                p,
                vec![
                    field(
                        p,
                        "Sync Copy & Paste",
                        Some("Copy text or screenshots on one laptop and paste on the other"),
                        switch("sw-cb", p, cb_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.clipboard_sync = !cb_on);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Block Crossing While Dragging Windows",
                        Some("Drag folders across edges freely while keeping app windows on their own screen"),
                        switch("sw-drag", p, drag_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.block_while_dragging = !drag_on);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Keep Cursor Inside Fullscreen Games",
                        None,
                        switch("sw-fs", p, fs_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.hold_fullscreen = !fs_on);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Quick Switch Key",
                        Some("Double-tap to jump between laptops (Ctrl+Alt+Home always returns home)"),
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(seg(
                                "trig-vk",
                                p,
                                &trig_opts,
                                cur_trig,
                                Rc::new(|v, cx| {
                                    let vk = match v.as_str() {
                                        "ralt" => 0xA5,
                                        "rshift" => 0xA1,
                                        _ => 0xA3,
                                    };
                                    update_cfg(cx, move |c| c.trigger_vk = vk);
                                }),
                            ))
                            .child(seg(
                                "trig-style",
                                p,
                                &[("double_tap", "Double-Tap"), ("hold", "Hold")],
                                cfg.trigger_style.as_str(),
                                Rc::new(|v, cx| {
                                    let st = if v == "hold" {
                                        TriggerStyle::Hold
                                    } else {
                                        TriggerStyle::DoubleTap
                                    };
                                    update_cfg(cx, move |c| c.trigger_style = st);
                                }),
                            )),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Edge Glow Color",
                        None,
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .child(switch("sw-glow", p, glow_on).on_click(move |_, _, cx| {
                                update_cfg(cx, move |c| c.edge_glow = !glow_on);
                            }))
                            .child(seg(
                                "glow-col",
                                p,
                                &[
                                    ("cyan", "Cyan"),
                                    ("violet", "Violet"),
                                    ("emerald", "Emerald"),
                                    ("amber", "Amber"),
                                ],
                                cfg.glow_accent.as_str(),
                                Rc::new(|v, cx| {
                                    let acc = GlowAccent::from_str_lossy(&v);
                                    update_cfg(cx, move |c| c.glow_accent = acc);
                                }),
                            )),
                    )
                    .into_any_element(),
                ],
            )),
        )
        .into_any_element()
}

// =========================================================================
// Page 4: System & Logs (1-Click Reload, Peer Sync & Clean Logs)
// =========================================================================

/// Clean interactive list of all available transport options (`Auto`, `USB-C`, `Ethernet`,
/// `Wi-Fi Direct`, `Wi-Fi`) showing live speed/latency and letting the user override the default
/// for ALL activities (mouse, keyboard, shared mic, clipboard & folder/file transfers).
fn transport_options_list(p: &Pal, snap: &MeshSnapshot) -> AnyElement {
    use crate::config::TransportPreference as Pref;
    use crate::direct_radio::DirectPathKind;
    let pp = *p;
    let current_pref = snap.config.transport_preference;

    let fmt_speed = |mbps: u64| -> Option<String> {
        if mbps >= 1000 {
            Some(format!("{:.1} Gbps", mbps as f32 / 1000.0))
        } else if mbps > 0 {
            Some(format!("{mbps} Mbps"))
        } else {
            None
        }
    };

    let best_rtt_for = |kind: DirectPathKind| -> Option<(String, f32)> {
        snap.peer_status
            .values()
            .flat_map(|st| st.live_paths.iter())
            .filter(|(k, _, _)| *k == kind)
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(_, ip, rtt)| (ip.clone(), *rtt))
    };

    let local_for = |kind: DirectPathKind| -> Option<&crate::direct_radio::LocalIface> {
        snap.local_ifaces.iter().find(|i| i.kind() == kind)
    };

    let is_active_now = |kind: DirectPathKind| -> bool {
        snap.peer_status
            .values()
            .any(|st| st.connected_out && (st.fast_kind == Some(kind) || st.link_kind == kind))
    };

    let tiers: [(Pref, Option<DirectPathKind>, &str, &str, &str); 5] = [
        (
            Pref::Auto,
            None,
            "sparkles",
            "Auto (Default Priority)",
            "Picks best live path automatically: USB-C > Ethernet > Wi-Fi Direct > Wi-Fi",
        ),
        (
            Pref::UsbC,
            Some(DirectPathKind::UsbCable),
            "usb",
            "USB-C · Thunderbolt / USB4",
            "No USB4/Thunderbolt P2P cable detected",
        ),
        (
            Pref::Ethernet,
            Some(DirectPathKind::DirectWired),
            "ethernet-port",
            "Ethernet LAN",
            "No Ethernet cable plugged in",
        ),
        (
            Pref::WifiDirect,
            Some(DirectPathKind::WifiDirectP2p),
            "radio-tower",
            "Wi-Fi Direct P2P",
            "Waiting for direct laptop-to-laptop radio",
        ),
        (
            Pref::Wifi,
            Some(DirectPathKind::UdpLanVo),
            "wifi",
            "Wi-Fi",
            "Wi-Fi not connected",
        ),
    ];

    let mut items: Vec<AnyElement> = Vec::with_capacity(5);
    for (pref, kind_opt, ic, title, fallback_desc) in tiers {
        let selected = current_pref == pref;
        let (available, active, subtitle) = match kind_opt {
            None => (true, false, fallback_desc.to_string()),
            Some(kind) => {
                let rtt_hit = best_rtt_for(kind);
                let loc = local_for(kind);
                let act = is_active_now(kind);
                let avail = rtt_hit.is_some() || loc.is_some();
                let desc = if let Some((peer_ip, rtt)) = rtt_hit {
                    let mut parts = vec![format!("Live · {rtt:.2} ms · peer {peer_ip}")];
                    if let Some(sp) = loc.and_then(|l| fmt_speed(l.speed_mbps)) {
                        parts.push(sp);
                    }
                    parts.join(" · ")
                } else if let Some(l) = loc {
                    let mut parts = vec![format!("Ready on {} ({})", l.name, l.ip)];
                    if let Some(sp) = fmt_speed(l.speed_mbps) {
                        parts.push(sp);
                    }
                    parts.join(" · ")
                } else if kind == DirectPathKind::WifiDirectP2p && !snap.wfd_status.is_empty() {
                    snap.wfd_status.clone()
                } else {
                    fallback_desc.to_string()
                };
                (avail, act, desc)
            }
        };

        let (icon_fg, icon_bg) = if active || selected {
            (pp.green, pp.green_soft)
        } else if available {
            (pp.blue, pp.blue_soft)
        } else {
            (pp.text3, pp.surface3)
        };

        let btn_id = format!("btn-pick-{}", pref.as_key());
        items.push(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .py(px(7.))
                .child(
                    div()
                        .size(px(28.))
                        .flex_none()
                        .rounded(px(7.))
                        .bg(icon_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(ic, 14., icon_fg)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(180.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if available { pp.text } else { pp.text2 })
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(if active { pp.green } else { pp.text3 })
                                .truncate()
                                .child(subtitle),
                        ),
                )
                .when(active, |d| d.child(pill(p, Tone::Ok, "In Use", false)))
                .child(
                    button(
                        btn_id,
                        p,
                        if selected { Kind::Primary } else { Kind::Secondary },
                        true,
                        if selected { Some("check") } else { None },
                        Some(if selected { "Selected" } else { "Use for All" }),
                    )
                    .on_click(move |_, _, cx| {
                        update_cfg(cx, move |c| c.transport_preference = pref);
                        notify(
                            cx,
                            Tone::Ok,
                            format!("All activities (mouse, keys, files, mic & camera) set to {}", pref.label()),
                        );
                    }),
                )
                .into_any_element(),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pp.text3)
                .child("CHOOSE CONNECTION FOR ALL ACTIVITIES (MOUSE, KEYS, MIC, CAM & FILES)"),
        )
        .child(rows(p, items))
        .into_any_element()
}

/// Live transport view: priority ladder, local adapters (USB-C / Ethernet / Wi-Fi), per-laptop
/// live paths, Type-C cable guidance, and a 1-click elevated firewall fix for cable networks.
fn connection_paths_card(p: &Pal, snap: &MeshSnapshot) -> Div {
    use crate::direct_radio::DirectPathKind;
    let pp = *p;
    let port = snap.bound_port;
    let has_usbc = snap
        .local_ifaces
        .iter()
        .any(|i| i.kind() == DirectPathKind::UsbCable);

    let ladder: [(&str, &str, bool); 5] = [
        ("usb", "USB-C", true),
        ("ethernet-port", "Ethernet LAN", true),
        ("radio-tower", "Wi-Fi Direct", false),
        ("wifi", "Wi-Fi", false),
        ("bluetooth", "Bluetooth (find)", false),
    ];
    let mut ladder_row = div().flex().flex_row().flex_wrap().items_center().gap(px(6.));
    for (i, (ic, label, cable)) in ladder.iter().enumerate() {
        if i > 0 {
            ladder_row = ladder_row.child(icon("chevron-right", 12., pp.text3));
        }
        let (fg, bg) = if *cable {
            (pp.green, pp.green_soft)
        } else {
            (pp.text2, pp.surface3)
        };
        ladder_row = ladder_row.child(
            div()
                .h(px(24.))
                .px(px(8.))
                .rounded_full()
                .bg(bg)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .child(icon(ic, 12., fg))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(*label),
                ),
        );
    }

    let iface_rows: Vec<AnyElement> = if snap.local_ifaces.is_empty() {
        vec![muted(p, "No active network adapters detected").into_any_element()]
    } else {
        snap.local_ifaces
            .iter()
            .map(|i| {
                let k = i.kind();
                let (fg, bg) = if k.is_cable() {
                    (pp.green, pp.green_soft)
                } else {
                    (pp.blue, pp.blue_soft)
                };
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .py(px(6.))
                    .child(
                        div()
                            .size(px(28.))
                            .flex_none()
                            .rounded(px(7.))
                            .bg(bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(k.icon_name(), 14., fg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pp.text)
                                    .child(if i.name.eq_ignore_ascii_case(k.short_label()) {
                                        k.short_label().to_string()
                                    } else {
                                        format!("{} · {}", k.short_label(), i.name)
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(pp.text3)
                                    .truncate()
                                    .child(i.desc.clone()),
                            ),
                    )
                    .when(i.is_link_local(), |d| d.child(pill(p, Tone::Ok, "Direct cable", false)))
                    .child(chip(p, format!("{}/{}", i.ip, i.prefix)))
                    .when(i.speed_mbps > 0, |d| {
                        d.child(chip(
                            p,
                            if i.speed_mbps >= 1000 {
                                format!("{:.1} Gbps", i.speed_mbps as f32 / 1000.0)
                            } else {
                                format!("{} Mbps", i.speed_mbps)
                            },
                        ))
                    })
                    .into_any_element()
            })
            .collect()
    };

    let peer_rows: Vec<AnyElement> = snap
        .config
        .peers
        .iter()
        .map(|peer| {
            let st = snap.peer_status.get(&peer.id).cloned().unwrap_or_default();
            let mut chips = div().flex().flex_row().flex_wrap().items_center().gap(px(6.));
            if st.live_paths.is_empty() {
                chips = chips.child(muted(
                    p,
                    if st.connected_out {
                        "Measuring paths…"
                    } else {
                        "Not connected"
                    },
                ));
            }
            for (idx, (k, ip, rtt)) in st.live_paths.iter().enumerate() {
                let best = idx == 0;
                let (fg, bg) = if best {
                    (pp.green, pp.green_soft)
                } else {
                    (pp.text2, pp.surface3)
                };
                chips = chips.child(
                    div()
                        .h(px(24.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .bg(bg)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.))
                        .child(icon(k.icon_name(), 12., fg))
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(fg)
                                .child(format!("{} {ip} · {rtt:.2} ms", k.short_label())),
                        ),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .py(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pp.text)
                                .child(peer.display_name().to_string()),
                        )
                        .when(st.connected_out, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(6.))
                                    .when(st.fast_kind == Some(st.link_kind), |d| {
                                        d.child(pill_icon(
                                            p,
                                            if st.link_kind.priority_rank() <= 2 {
                                                Tone::Ok
                                            } else {
                                                Tone::Info
                                            },
                                            st.link_kind.icon_name(),
                                            format!("All Activities: {}", st.link_kind.short_label()),
                                        ))
                                    })
                                    .when(st.fast_kind != Some(st.link_kind), |d| {
                                        d.child(pill_icon(
                                            p,
                                            if st.link_kind.priority_rank() <= 2 {
                                                Tone::Ok
                                            } else {
                                                Tone::Info
                                            },
                                            st.link_kind.icon_name(),
                                            format!("Keys · Files: {}", st.link_kind.short_label()),
                                        ))
                                        .child(pill_icon(
                                            p,
                                            if st.fast_kind.is_some_and(|k| k.priority_rank() <= 2) {
                                                Tone::Ok
                                            } else {
                                                Tone::Info
                                            },
                                            st.fast_kind.unwrap_or(st.link_kind).icon_name(),
                                            format!(
                                                "Mouse · Mic: {}",
                                                st.fast_kind
                                                    .map(|k| k.short_label())
                                                    .unwrap_or("TCP")
                                            ),
                                        ))
                                    }),
                            )
                        }),
                )
                .child(chips)
                .into_any_element()
        })
        .collect();

    cardbox(p)
        .p(px(18.))
        .gap(px(12.))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(260.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(h2(p, "Connection Paths"))
                        .child(muted(
                            p,
                            "WinGlide always uses the best live path and switches automatically when a cable is plugged in or removed",
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            button(
                                "btn-reconnect-paths",
                                p,
                                Kind::Secondary,
                                true,
                                Some("refresh-cw"),
                                Some("Reconnect Paths"),
                            )
                            .on_click(|_, _, cx| {
                                send_cmd(cx, MeshCommand::ReconnectPaths);
                                notify(cx, Tone::Info, "Re-scanning USB-C, Ethernet, Wi-Fi Direct & Wi-Fi…");
                            }),
                        )
                        .child(
                            button(
                                "btn-fw-fix",
                                p,
                                Kind::Secondary,
                                true,
                                Some("shield-check"),
                                Some("Allow on Cable Networks"),
                            )
                            .on_click(move |_, _, cx| match config::run_firewall_fix_elevated(port) {
                                Ok(()) => notify(
                                    cx,
                                    Tone::Ok,
                                    "Approve the Windows prompt to allow WinGlide on USB-C & Ethernet cable networks",
                                ),
                                Err(e) => notify(cx, Tone::Err, e),
                            }),
                        ),
                ),
        )
        .child(ladder_row)
        .child(transport_options_list(p, snap))
        .when(!has_usbc && !snap.local_ifaces.iter().any(|i| i.kind() == DirectPathKind::DirectWired), |d| {
            d.child(banner(
                p,
                Tone::Info,
                "usb",
                "Connect with a Type-C to Type-C cable",
                "Use a USB4 / Thunderbolt 3, 4 or 5 C-to-C data cable between both laptops' Thunderbolt/USB4 ports. Windows creates a \"USB4 P2P Network Adapter\" (or \"Thunderbolt Networking\") on its own and WinGlide moves keyboard, mouse, clipboard, mic and folder transfers onto it within seconds. A plain USB 3 or charging-only C-to-C cable cannot link two laptops — use a USB4/Thunderbolt cable, an Ethernet cable, or a USB-C bridge transfer cable. Then click Allow on Cable Networks once on each laptop.",
            ))
        })
        .child(
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pp.text3)
                        .child("THIS LAPTOP'S ADAPTERS"),
                )
                .child(rows(p, iface_rows)),
        )
        .when(!peer_rows.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pp.text3)
                            .child("LIVE PATHS TO PAIRED LAPTOPS"),
                    )
                    .child(rows(p, peer_rows)),
            )
        })
}

/// "Automatic Updates" settings row: live status, on/off switch and Check / Restart & Update.
fn update_field(p: &Pal, auto_on: bool, status_label: &str) -> AnyElement {
    use crate::updater::{self, UpdateStatus};
    let st = updater::status();
    let (btn_icon, btn_label) = match &st {
        UpdateStatus::Ready { .. } => ("refresh-cw", "Restart & Update"),
        UpdateStatus::Available { .. } => ("download", "Download"),
        UpdateStatus::Checking | UpdateStatus::Downloading { .. } | UpdateStatus::Installing { .. } => {
            ("loader", "Working…")
        }
        _ => ("refresh-cw", "Check Now"),
    };
    let help = format!(
        "{status_label} · installs from GitHub Releases when you're away from the keyboard"
    );
    field(
        p,
        "Automatic Updates",
        Some(&help),
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .child(
                button(
                    "btn-update-now",
                    p,
                    if st.is_ready() { Kind::Primary } else { Kind::Secondary },
                    true,
                    Some(btn_icon),
                    Some(btn_label),
                )
                .on_click(|_, _, _| updater::on_update_clicked()),
            )
            .child(switch("sw-auto-update", p, auto_on).on_click(move |_, _, cx| {
                let next = !auto_on;
                update_cfg(cx, move |c| c.auto_update = next);
                updater::set_enabled(next);
            })),
    )
    .into_any_element()
}

/// Unified "Installed Helpers & Cleanup" card: shows every optional Windows service, virtual
/// driver, and firewall rule WinGlide can install, with per-helper Install/Uninstall actions and a
/// one-click "Uninstall All Helpers" button (one UAC prompt, never touches real hardware devices).
fn installed_helpers_card(p: &Pal, snap: &MeshSnapshot, cx: &App) -> Div {
    use crate::secure_input::{HelperStatus, helper_connected, helper_status_cached};

    let inv = helpers_cleanup::inventory();
    let phase = helpers_cleanup::phase();
    let busy = matches!(phase, CleanupPhase::Running { .. });
    let confirm_all = app(cx).confirm_uninstall_all_helpers;
    let port = snap.bound_port;

    let peer_name_for_mic = snap
        .config
        .peers
        .first()
        .map(|pr| pr.display_name().to_string())
        .unwrap_or_else(|| "Other Laptop".into());

    // Combine instant SCM cache with background probe so the card is live immediately on open.
    let input_status = if inv.probed {
        inv.input_helper_status
    } else {
        helper_status_cached()
    };
    let has_input = matches!(input_status, HelperStatus::Running | HelperStatus::Stopped)
        || inv.input_helper_files_present;
    let has_vmic_driver = inv.has_virtual_mic_driver();
    let has_vmic_ghost = inv.has_virtual_mic_ghost(&snap.audio_inventory);
    let has_vmic = has_vmic_driver || has_vmic_ghost;
    let has_vcam = inv.has_virtual_cam(snap.camera_inventory.vcam_registered);
    let fw_count = inv.firewall_rule_count;
    let has_fw = fw_count > 0;
    let installed_total = usize::from(has_input)
        + usize::from(has_vmic)
        + usize::from(has_vcam)
        + usize::from(has_fw);

    let (input_tone, input_lbl, input_dot) = match input_status {
        HelperStatus::NotInstalled if inv.input_helper_files_present => (Tone::Warn, "Leftover Files", true),
        HelperStatus::NotInstalled => (Tone::Neutral, "Not installed", false),
        HelperStatus::Running if helper_connected() => (Tone::Ok, "Active", true),
        HelperStatus::Running => (Tone::Info, "Connecting…", true),
        HelperStatus::Stopped => (Tone::Warn, "Stopped", true),
        HelperStatus::Unknown => (Tone::Neutral, "Checking…", false),
    };

    let (vmic_tone, vmic_lbl, vmic_dot) = if has_vmic_driver {
        (Tone::Ok, "Installed", true)
    } else if has_vmic_ghost {
        (Tone::Warn, "Stale Entry", true)
    } else if !inv.probed {
        (Tone::Neutral, "Checking…", false)
    } else {
        (Tone::Neutral, "Not installed", false)
    };

    let (vcam_tone, vcam_lbl, vcam_dot) = if inv.virtual_cam_registered || snap.camera_inventory.vcam_registered {
        (Tone::Ok, "Registered", true)
    } else if inv.virtual_cam_dir_exists {
        (Tone::Warn, "Files Present", true)
    } else if !inv.probed {
        (Tone::Neutral, "Checking…", false)
    } else {
        (Tone::Neutral, "Not installed", false)
    };

    let (fw_tone, fw_lbl, fw_dot) = if fw_count > 0 {
        (
            Tone::Ok,
            format!("{fw_count} rule{}", if fw_count == 1 { "" } else { "s" }),
            true,
        )
    } else if !inv.probed {
        (Tone::Neutral, "Checking…".to_string(), false)
    } else {
        (Tone::Neutral, "None".to_string(), false)
    };

    let header_badge = if let CleanupPhase::Running { ref label } = phase {
        pill(p, Tone::Info, format!("Removing {label}…"), true)
    } else if !inv.probed {
        pill(p, Tone::Neutral, "Checking…", false)
    } else if installed_total > 0 {
        pill(
            p,
            Tone::Warn,
            format!(
                "{installed_total} helper{} installed",
                if installed_total == 1 { "" } else { "s" }
            ),
            true,
        )
    } else {
        pill(p, Tone::Ok, "All clean", true)
    };

    let uninstall_all_btn = button(
        "btn-uninstall-all-helpers",
        p,
        if installed_total > 0 {
            Kind::Danger
        } else {
            Kind::Secondary
        },
        true,
        Some("trash"),
        Some(if busy {
            "Uninstalling…"
        } else if installed_total > 0 {
            "Uninstall All Helpers"
        } else {
            "Clean Up All"
        }),
    )
    .on_click(move |_, _, cx| {
        if helpers_cleanup::is_running() {
            return;
        }
        let st = cx.global_mut::<AppState>();
        st.confirm_uninstall_all_helpers = !st.confirm_uninstall_all_helpers;
        cx.refresh_windows();
    });

    let input_row = field(
        p,
        "Admin Input Helper (WinGlideInput)",
        Some(
            "LocalSystem service in %ProgramFiles%\\WinGlide so your other laptop can click UAC prompts, type at the lock screen and use admin apps.",
        ),
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(pill(p, input_tone, input_lbl, input_dot))
            .child(if has_input {
                button("btn-helper-uninstall-input", p, Kind::Danger, true, Some("trash"), Some("Uninstall"))
                    .on_click(move |_, _, cx| {
                        if !helpers_cleanup::is_running() {
                            start_helper_uninstall(cx, HelperScope::input_helper());
                        }
                    })
            } else {
                button("btn-helper-install-input", p, Kind::Secondary, true, Some("shield-check"), Some("Install"))
                    .on_click(move |_, _, cx| match crate::secure_input::spawn_elevated_helper_action(true) {
                        Ok(()) => {
                            helpers_cleanup::refresh_inventory_async();
                            notify(
                                cx,
                                Tone::Info,
                                "Approve the Windows prompt to install the Admin Input Helper",
                            );
                        }
                        Err(e) => notify(cx, Tone::Err, e),
                    })
            }),
    )
    .into_any_element();

    let vmic_row = field(
        p,
        "Virtual Microphone (VB-Audio Virtual Cable)",
        Some(
            "Virtual audio cable used by Shared Microphone. Uninstalling removes only VB-Audio and never touches Realtek, Bluetooth, USB mics or speakers.",
        ),
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(pill(p, vmic_tone, vmic_lbl, vmic_dot))
            .child(if has_vmic {
                let lbl = if has_vmic_driver { "Uninstall" } else { "Clean Up" };
                button("btn-helper-uninstall-mic", p, Kind::Danger, true, Some("trash"), Some(lbl))
                    .on_click(move |_, _, cx| {
                        if !helpers_cleanup::is_running() {
                            start_helper_uninstall(cx, HelperScope::virtual_mic());
                        }
                    })
            } else {
                let pnm = peer_name_for_mic.clone();
                button("btn-helper-install-mic", p, Kind::Secondary, true, Some("download"), Some("Install"))
                    .on_click(move |_, _, cx| match provision_named_control_panel_mic(&pnm) {
                        Ok(lbl) => {
                            send_cmd(cx, MeshCommand::RefreshAudioInventory);
                            helpers_cleanup::refresh_inventory_async();
                            notify(cx, Tone::Ok, format!("Installing '{lbl}'…"));
                        }
                        Err(e) => notify(cx, Tone::Err, e),
                    })
            }),
    )
    .into_any_element();

    let vcam_row = field(
        p,
        "Virtual Webcam (WinGlide Camera)",
        Some(
            "Windows 11 Media Foundation COM source (C:\\ProgramData\\WinGlide\\winglide_vcam.dll) for Shared Webcam.",
        ),
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(pill(p, vcam_tone, vcam_lbl, vcam_dot))
            .child(if has_vcam {
                button("btn-helper-uninstall-cam", p, Kind::Danger, true, Some("trash"), Some("Uninstall"))
                    .on_click(move |_, _, cx| {
                        if !helpers_cleanup::is_running() {
                            start_helper_uninstall(cx, HelperScope::virtual_cam());
                        }
                    })
            } else {
                button("btn-helper-install-cam", p, Kind::Secondary, true, Some("shield-check"), Some("Enable"))
                    .on_click(|_, _, cx| match run_vcam_register_elevated() {
                        Ok(()) => {
                            send_cmd(cx, MeshCommand::RefreshCameraInventory);
                            helpers_cleanup::refresh_inventory_async();
                            notify(cx, Tone::Ok, "Approve the Windows prompt to register WinGlide Camera");
                        }
                        Err(e) => notify(cx, Tone::Err, e),
                    })
            }),
    )
    .into_any_element();

    let fw_row = field(
        p,
        "Windows Firewall Rules (WinGlide)",
        Some("Inbound allow rules for USB-C, Ethernet and LAN discovery on Private & Public networks."),
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(pill(p, fw_tone, fw_lbl, fw_dot))
            .child(if has_fw {
                button("btn-helper-uninstall-fw", p, Kind::Ghost, true, Some("trash"), Some("Remove"))
                    .on_click(move |_, _, cx| {
                        if !helpers_cleanup::is_running() {
                            start_helper_uninstall(cx, HelperScope::firewall_rules());
                        }
                    })
            } else {
                button("btn-helper-install-fw", p, Kind::Secondary, true, Some("shield-check"), Some("Allow"))
                    .on_click(move |_, _, cx| match config::run_firewall_fix_elevated(port) {
                        Ok(()) => {
                            helpers_cleanup::refresh_inventory_async();
                            notify(
                                cx,
                                Tone::Ok,
                                "Approve the Windows prompt to allow WinGlide on cable & LAN networks",
                            );
                        }
                        Err(e) => notify(cx, Tone::Err, e),
                    })
            }),
    )
    .into_any_element();

    let mut card = cardbox(p).child(
        div()
            .px(px(18.))
            .py(px(14.))
            .border_b_1()
            .border_color(p.line)
            .flex()
            .flex_row()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(260.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(h2(p, "Installed Helpers & Cleanup"))
                            .child(header_badge),
                    )
                    .child(muted(
                        p,
                        "Cleanly uninstall individual helpers or remove every Windows service, virtual driver and firewall rule WinGlide installed in one admin prompt. Never touches real microphones, speakers or webcams.",
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        button("btn-refresh-helpers", p, Kind::Ghost, true, Some("refresh-cw"), Some("Refresh"))
                            .on_click(|_, _, cx| {
                                helpers_cleanup::refresh_inventory_async();
                                send_cmd(cx, MeshCommand::RefreshAudioInventory);
                                send_cmd(cx, MeshCommand::RefreshCameraInventory);
                                notify(cx, Tone::Info, "Checked installed helpers");
                            }),
                    )
                    .child(uninstall_all_btn),
            ),
    );

    if confirm_all && !busy {
        card = card.child(
            div()
                .px(px(18.))
                .py(px(12.))
                .bg(p.red_soft)
                .border_b_1()
                .border_color(p.line2)
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(10.))
                        .child(icon("triangle-alert", 16., p.red))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .child("Uninstall all WinGlide helpers on this PC?"),
                                )
                                .child(muted(
                                    p,
                                    "Stops active mic/speaker/webcam sharing, restores your Windows default mic, and removes the Admin Input Helper (WinGlideInput), Virtual Mic (VB-Audio), Virtual Webcam (winglide_vcam.dll) and WinGlide firewall rules in one Windows admin prompt. Paired laptops & settings stay intact.",
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            button("btn-cancel-uninstall-all", p, Kind::Ghost, true, None, Some("Cancel"))
                                .on_click(|_, _, cx| {
                                    cx.global_mut::<AppState>().confirm_uninstall_all_helpers = false;
                                    cx.refresh_windows();
                                }),
                        )
                        .child(
                            button(
                                "btn-confirm-uninstall-all",
                                p,
                                Kind::Danger,
                                true,
                                Some("trash"),
                                Some("Confirm Uninstall All"),
                            )
                            .on_click(|_, _, cx| {
                                start_helper_uninstall(cx, HelperScope::all());
                            }),
                        ),
                ),
        );
    }

    if let CleanupPhase::Finished(report) = phase {
        let tone = if !report.errors.is_empty() {
            Tone::Err
        } else if report.reboot_recommended || !report.warnings.is_empty() {
            Tone::Warn
        } else {
            Tone::Ok
        };
        let (fg, bg) = p.tone(tone);
        let ic = match tone {
            Tone::Ok => "circle-check",
            Tone::Err => "circle-alert",
            _ => "triangle-alert",
        };
        let mut detail = report.summary_line();
        if !report.warnings.is_empty() {
            detail.push_str(" · ");
            detail.push_str(&report.warnings.join(" · "));
        }
        let log_target = if report.log_path.is_empty() {
            helpers_cleanup::uninstall_log_path()
        } else {
            std::path::PathBuf::from(&report.log_path)
        };
        card = card.child(
            div()
                .px(px(18.))
                .py(px(12.))
                .bg(bg)
                .border_b_1()
                .border_color(p.line)
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(220.))
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(8.))
                        .child(icon(ic, 15., fg))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.5))
                                .text_color(p.text)
                                .child(detail),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            button("btn-open-helper-log", p, Kind::Secondary, true, Some("external-link"), Some("View Log"))
                                .on_click(move |_, _, _| reveal_in_explorer(&log_target)),
                        )
                        .child(
                            button("btn-dismiss-helper-report", p, Kind::Ghost, true, Some("x"), None)
                                .on_click(|_, _, _| helpers_cleanup::dismiss_report()),
                        ),
                ),
        );
    }

    card.child(rows(p, vec![input_row, vmic_row, vcam_row, fw_row]))
}

fn system_page(p: &Pal, window: &mut Window, cx: &mut App) -> AnyElement {
    let snap = app(cx).snap.clone();
    let autostart = app(cx).autostart;
    let draft_name = app(cx).name_draft.clone();
    let fw_cmd = firewall_powershell_command(snap.bound_port);
    let fw_copy = fw_cmd.clone();
    let direct_on = snap.config.auto_direct_link;

    let name_in = text_input(
        window,
        cx,
        "machine-name",
        &draft_name,
        "Laptop Name",
        Rc::new(|v, cx| {
            cx.global_mut::<AppState>().name_draft = v;
        }),
    );

    let first_peer = snap
        .config
        .peers
        .first()
        .map(|pr| (pr.id.clone(), pr.display_name().to_string()));

    div()
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(h1(p, "System & Logs"))
                .child(sub(p, "Reload WinGlide, sync app updates to your other laptop, and view live logs.")),
        )
        .child(
            cardbox(p).child(rows(
                p,
                vec![
                    field(
                        p,
                        "Reload WinGlide",
                        Some("Restarts WinGlide cleanly in 1 second if audio or network settings changed"),
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                button(
                                    "btn-reload-self",
                                    p,
                                    Kind::Secondary,
                                    true,
                                    Some("refresh-cw"),
                                    Some("Reload This PC"),
                                )
                                .on_click(|_, _, cx| send_cmd(cx, MeshCommand::RestartSelf)),
                            )
                            .child(
                                button(
                                    "btn-reload-both",
                                    p,
                                    Kind::Primary,
                                    true,
                                    Some("refresh-cw"),
                                    Some("Reload Both PCs"),
                                )
                                .on_click(|_, _, cx| send_cmd(cx, MeshCommand::ReloadAll)),
                            ),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Sync App Version to Connected Laptop",
                        Some("Sends this exact WinGlide version to your other laptop and reloads it"),
                        if let Some((pid, pnm)) = first_peer {
                            button(
                                "btn-push-update",
                                p,
                                Kind::Secondary,
                                true,
                                Some("send"),
                                Some(&format!("Sync v{} to {pnm}", env!("CARGO_PKG_VERSION"))),
                            )
                            .on_click(move |_, _, cx| {
                                send_cmd(cx, MeshCommand::PushUpdateToPeer(pid.clone()));
                                notify(cx, Tone::Ok, format!("Sending WinGlide update to {pnm}…"));
                            })
                            .into_any_element()
                        } else {
                            muted(p, "Pair a laptop first").into_any_element()
                        },
                    )
                    .into_any_element(),
                ],
            )),
        )
        .child(installed_helpers_card(p, &snap, cx))
        .child(connection_paths_card(p, &snap))
        .child(
            cardbox(p).child(rows(
                p,
                vec![
                    field(
                        p,
                        "This Laptop's Name",
                        None,
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(div().w(px(210.)).child(input_el(&name_in, false)))
                            .child(
                                button("btn-save-name", p, Kind::Secondary, true, Some("check"), Some("Save"))
                                    .on_click(|_, _, cx| {
                                        let nm = app(cx).name_draft.trim().to_string();
                                        if !nm.is_empty() {
                                            update_cfg(cx, move |c| c.machine_name = nm.clone());
                                            notify(cx, Tone::Ok, "Saved name");
                                        }
                                    }),
                            ),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Fast Direct Wireless Link",
                        Some("Uses low-latency direct UDP & Bluetooth discovery automatically"),
                        switch("sw-direct-boost", p, direct_on).on_click(move |_, _, cx| {
                            let next = !direct_on;
                            update_cfg(cx, move |c| {
                                c.auto_direct_link = next;
                                c.ble_discovery = next;
                            });
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Start Automatically with Windows",
                        Some("Enabled by default — launches WinGlide silently in the system tray at login"),
                        switch("sw-autostart", p, autostart).on_click(|_, _, cx| {
                            crate::toggle_autostart(cx);
                        }),
                    )
                    .into_any_element(),
                    update_field(p, snap.config.auto_update, &app(cx).update_label),
                    field(
                        p,
                        "Appearance",
                        None,
                        seg(
                            "app-theme",
                            p,
                            &[
                                ("system", "System"),
                                ("dark", "Dark"),
                                ("light", "Light"),
                            ],
                            &snap.config.theme,
                            Rc::new(|v, cx| set_theme(cx, v)),
                        ),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Settings & Log Files",
                        Some(if config::is_portable_mode() {
                            "Portable folder beside winglide.exe"
                        } else {
                            "%LOCALAPPDATA%\\winglide"
                        }),
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.))
                            .child(
                                button("btn-copy-fw", p, Kind::Ghost, true, Some("terminal"), Some("Copy Firewall Rule"))
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(fw_copy.clone()));
                                        notify(cx, Tone::Ok, "Copied PowerShell firewall command");
                                    }),
                            )
                            .child(
                                button("btn-open-dir", p, Kind::Secondary, true, None, Some("Open Folder"))
                                    .on_click(|_, _, _| config::open_folder(&config::data_dir())),
                            ),
                    )
                    .into_any_element(),
                ],
            )),
        )
        .child({
            let combined_copy = crate::format_both_pcs_report(&snap);
            let mut local_card = cardbox(p).p(px(18.)).gap(px(10.)).child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(h2(p, "This Laptop Log & Audio Check"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                button("btn-local-test-mic", p, Kind::Secondary, true, Some("activity"), Some("Test Mic"))
                                    .on_click(|_, _, cx| {
                                        send_cmd(cx, MeshCommand::RunLocalAudioAction("run_mic_selftest".into()));
                                        notify(cx, Tone::Info, "Testing Virtual Mic loopback on this laptop…");
                                    }),
                            )
                            .child(
                                button("btn-local-fix-audio", p, Kind::Secondary, true, Some("wrench"), Some("Fix Audio"))
                                    .on_click(|_, _, cx| {
                                        send_cmd(cx, MeshCommand::RunLocalAudioAction("repair_audio".into()));
                                        notify(cx, Tone::Info, "Repairing VB-Cable endpoints on this laptop…");
                                    }),
                            )
                            .child(
                                button("btn-local-unmute", p, Kind::Ghost, true, Some("volume-2"), Some("Stop & Unmute"))
                                    .on_click(|_, _, cx| {
                                        send_cmd(cx, MeshCommand::RunLocalAudioAction("unmute_speaker".into()));
                                        notify(cx, Tone::Ok, "Stopped speaker sharing and unmuted this laptop's speaker");
                                    }),
                            )
                            .child(
                                button("btn-copy-both-logs", p, Kind::Primary, true, Some("terminal"), Some("Copy Both PCs Logs"))
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(combined_copy.clone()));
                                        notify(cx, Tone::Ok, "Copied both laptops' audio diagnostics & logs");
                                    }),
                            ),
                    ),
            );
            if !snap.local_self_test.is_empty() {
                let ok = snap.local_self_test.starts_with("PASS");
                local_card = local_card.child(banner(
                    p,
                    if ok { Tone::Ok } else { Tone::Err },
                    if ok { "circle-check" } else { "triangle-alert" },
                    "Local Virtual Mic Self-Test",
                    &snap.local_self_test,
                ));
            }
            if !snap.local_audio_diag.is_empty() {
                local_card = local_card.child(code_block(p, snap.local_audio_diag.iter().cloned()));
            }
            local_card.child(code_block(p, snap.logs.iter().cloned()))
        })
        .children(snap.peer_diags.iter().map(|(pid, diag)| {
            let vmic = diag
                .virtual_mic_name
                .as_deref()
                .unwrap_or("Not installed");
            let summary = format!(
                "v{} · Mic: {} (TX={} {}%, RX={} {}%) · Speaker: TX={} (muted={}) RX={} · Virtual Mic: {}",
                diag.version,
                diag.mic_share_mode,
                if diag.mic_tx_active { "On" } else { "Off" },
                diag.mic_tx_level,
                if diag.mic_rx_active { "On" } else { "Off" },
                diag.mic_rx_level,
                if diag.speaker_tx_active { "On" } else { "Off" },
                diag.speaker_tx_local_muted,
                if diag.speaker_rx_active { "On" } else { "Off" },
                vmic,
            );
            let pid_test = pid.clone();
            let pid_fix = pid.clone();
            let pid_unmute = pid.clone();
            let pid_ref = pid.clone();
            let pnm_test = diag.machine_name.clone();
            let pnm_fix = diag.machine_name.clone();
            let pnm_unmute = diag.machine_name.clone();
            let mut peer_card = cardbox(p)
                .p(px(18.))
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .child(h2(p, &format!("{} Log & Remote Control", diag.machine_name)))
                                .child(chip(p, format!("v{}", diag.version))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    button(
                                        sid(format!("btn-peer-test-{pid}")),
                                        p,
                                        Kind::Secondary,
                                        true,
                                        Some("activity"),
                                        Some("Test Remote Mic"),
                                    )
                                    .on_click(move |_, _, cx| {
                                        send_cmd(
                                            cx,
                                            MeshCommand::SendRemoteAudioAction {
                                                peer_id: pid_test.clone(),
                                                action: "run_mic_selftest".into(),
                                            },
                                        );
                                        notify(cx, Tone::Info, format!("Testing Virtual Mic on {pnm_test}…"));
                                    }),
                                )
                                .child(
                                    button(
                                        sid(format!("btn-peer-fix-{pid}")),
                                        p,
                                        Kind::Secondary,
                                        true,
                                        Some("wrench"),
                                        Some("Fix Remote Audio"),
                                    )
                                    .on_click(move |_, _, cx| {
                                        send_cmd(
                                            cx,
                                            MeshCommand::SendRemoteAudioAction {
                                                peer_id: pid_fix.clone(),
                                                action: "repair_audio".into(),
                                            },
                                        );
                                        notify(cx, Tone::Info, format!("Repairing audio endpoints on {pnm_fix}…"));
                                    }),
                                )
                                .child(
                                    button(
                                        sid(format!("btn-peer-unmute-{pid}")),
                                        p,
                                        Kind::Ghost,
                                        true,
                                        Some("volume-2"),
                                        Some("Stop & Unmute"),
                                    )
                                    .on_click(move |_, _, cx| {
                                        send_cmd(
                                            cx,
                                            MeshCommand::SendRemoteAudioAction {
                                                peer_id: pid_unmute.clone(),
                                                action: "unmute_speaker".into(),
                                            },
                                        );
                                        notify(cx, Tone::Ok, format!("Stopping speaker share & unmuting {pnm_unmute}…"));
                                    }),
                                )
                                .child(
                                    button(
                                        sid(format!("btn-peer-refresh-{pid}")),
                                        p,
                                        Kind::Ghost,
                                        true,
                                        Some("refresh-cw"),
                                        None,
                                    )
                                    .on_click(move |_, _, cx| {
                                        send_cmd(
                                            cx,
                                            MeshCommand::SendRemoteAudioAction {
                                                peer_id: pid_ref.clone(),
                                                action: "refresh_diag".into(),
                                            },
                                        );
                                    }),
                                ),
                        ),
                )
                .child(muted(p, &summary));
            if !diag.last_self_test.is_empty() {
                let ok = diag.last_self_test.starts_with("PASS");
                peer_card = peer_card.child(banner(
                    p,
                    if ok { Tone::Ok } else { Tone::Err },
                    if ok { "circle-check" } else { "triangle-alert" },
                    &format!("{} Virtual Mic Self-Test", diag.machine_name),
                    &diag.last_self_test,
                ));
            }
            if !diag.audio_diag.is_empty() {
                peer_card = peer_card.child(code_block(p, diag.audio_diag.iter().cloned()));
            }
            peer_card.child(code_block(p, diag.logs.iter().cloned()))
        }))
        .into_any_element()
}

// =========================================================================
// Toast & First-Close Tray Modal
// =========================================================================

fn toast_overlay(p: &Pal, cx: &App) -> Option<Div> {
    let t = app(cx).toast.as_ref()?;
    let (fg, _) = p.tone(t.tone);
    let ic = match t.tone {
        Tone::Ok => "circle-check",
        Tone::Err => "circle-alert",
        Tone::Warn => "triangle-alert",
        _ => "info",
    };
    let id = t.id;
    let body = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .min_w(px(240.))
        .max_w(px(400.))
        .pl(px(12.))
        .pr(px(16.))
        .py(px(10.))
        .rounded(px(10.))
        .bg(p.surface2)
        .border_1()
        .border_color(p.line2)
        .shadow_lg()
        .text_size(px(13.))
        .text_color(p.text)
        .child(icon(ic, 16., fg))
        .child(div().flex_1().child(t.text.clone()));

    Some(
        div()
            .absolute()
            .bottom(px(20.))
            .right(px(20.))
            .child(
                div()
                    .id(sid(format!("toast-{id}")))
                    .cursor_pointer()
                    .on_click(|_, _, cx| {
                        cx.global_mut::<AppState>().toast = None;
                        cx.refresh_windows();
                    })
                    .child(body.with_animation(
                        SharedString::from(format!("toast-in-{id}")),
                        Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                        |d, k| d.opacity(k).mt(px(8. * (1. - k))),
                    )),
            ),
    )
}

