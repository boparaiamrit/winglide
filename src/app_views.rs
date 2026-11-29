//! Main GPUI Kit window frame and all four WinGlide pages:
//! 1. Overview (Live Ownership Hero + 3-Laptop Visual Desk Arrangement + Paired Laptops)
//! 2. Pair a Laptop (6-Digit Code Host + Auto-Discovered LAN Laptops + 3-Laptop Mesh Check)
//! 3. Crossing & Input (Edge Resistance, Trigger Key, Drag/Fullscreen Guards, Clipboard, Glow)
//! 4. Network & System (Identity, Port, Startup, Theme, Windows Firewall Helper, Live Log)

use crate::audio_bridge::{open_sound_control_panel_recording, provision_named_control_panel_mic};
use crate::config::{
    self, BeamDest, GlowAccent, MicShareMode, TRIGGER_VK_CHOICES, TriggerStyle,
    firewall_powershell_command, reveal_in_explorer, trigger_vk_label,
};
use crate::direct_radio::BleNearbySighting;
use crate::edge::Side;
use crate::file_beam::{format_bytes, spawn_pick_folder_dialog};
use crate::mesh::MeshCommand;
use crate::ui::*;
use crate::{AppState, Page, app, close_main_window, go, go_back, go_forward, notify, send_cmd, set_theme, update_cfg};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::rc::Rc;
use std::time::Duration;

pub fn root(window: &mut Window, cx: &mut App) -> AnyElement {
    let p = pal(cx);
    let close_hint = app(cx).close_hint;
    let title = titlebar(&p, cx);
    let rail_el = icon_rail(&p, cx);
    let content = main_panel(&p, window, cx);
    let toast_el = toast_overlay(&p, cx);
    let modal_el = if close_hint {
        Some(close_hint_dialog(&p))
    } else {
        None
    };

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
        .when_some(modal_el, |d, m| d.child(m))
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

    // Center live status pill inside non-clickable drag spacer
    bar = bar.child(
        div()
            .id("tb-drag")
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .window_control_area(WindowControlArea::Drag)
            .when_some(driving_name, |d, n| {
                d.child(pill(&pp, Tone::Accent, format!("Controlling {n}"), true))
            })
            .when_some(driven_name, |d, n| {
                d.child(pill(&pp, Tone::Info, format!("Controlled by {n}"), true))
            })
            .when(st.snap.mic_tx_active, |d| {
                d.child(pill(&pp, Tone::Ok, "Mic Sharing · 24 kHz", true))
            })
            .when(st.snap.mic_rx_active, |d| {
                d.child(pill(&pp, Tone::Info, "Remote Mic Live", true))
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
                        if bm.sending { "Beaming" } else { "Receiving" },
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
            item("Pair a Windows Laptop…", Some("Ctrl+P"), false, Rc::new(|_, cx| go(cx, Page::Pair))),
            item("Bring Input Home", Some("Right Ctrl ×2"), false, Rc::new(|_, cx| send_cmd(cx, MeshCommand::BringInputHome))),
            item(
                if paused { "Resume Edge Crossing" } else { "Pause Edge Crossing" },
                None,
                paused,
                Rc::new(move |_, cx| send_cmd(cx, MeshCommand::SetPaused(!paused))),
            ),
            item("Open Settings Folder", None, false, Rc::new(|_, _| config::open_folder(&config::data_dir()))),
            item("Close Window to Tray", None, false, Rc::new(|win, _| win.remove_window())),
            item("Quit WinGlide", Some("Ctrl+Q"), false, Rc::new(|_, cx| cx.quit())),
        ],
        "view" => vec![
            item("Overview & 3-Laptop Desk", Some("Ctrl+1"), false, Rc::new(|_, cx| go(cx, Page::Overview))),
            item("Pair a Laptop", Some("Ctrl+2"), false, Rc::new(|_, cx| go(cx, Page::Pair))),
            item("Crossing & Input", Some("Ctrl+3"), false, Rc::new(|_, cx| go(cx, Page::Crossing))),
            item("Network & System", Some("Ctrl+4"), false, Rc::new(|_, cx| go(cx, Page::System))),
            item("Theme: Match Windows", None, theme == "system", Rc::new(|_, cx| set_theme(cx, "system".into()))),
            item("Theme: Dark", None, theme == "dark", Rc::new(|_, cx| set_theme(cx, "dark".into()))),
            item("Theme: Light", None, theme == "light", Rc::new(|_, cx| set_theme(cx, "light".into()))),
        ],
        _ => vec![
            item(
                concat!("About WinGlide v", env!("CARGO_PKG_VERSION")),
                None,
                false,
                Rc::new(|_, cx| {
                    notify(
                        cx,
                        Tone::Info,
                        concat!(
                            "WinGlide v",
                            env!("CARGO_PKG_VERSION"),
                            " · Pure Rust + GPUI Continuity KVM (BLE + Wi-Fi Direct + AC_VO UDP)"
                        ),
                    )
                }),
            ),
            item(
                "Emergency Rescue: Ctrl+Alt+Home",
                None,
                false,
                Rc::new(|_, cx| notify(cx, Tone::Neutral, "Press Ctrl+Alt+Home anytime to force input back to this PC")),
            ),
        ],
    };

    div()
        .occlude()
        .mt(px(34.))
        .min_w(px(250.))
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
        "Crossing paused".to_string()
    } else if connected_count > 0 {
        format!("{connected_count} laptop{} online", if connected_count == 1 { "" } else { "s" })
    } else {
        "Waiting for peers".to_string()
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
        .child(item("overview", "house", "Overview & Desk", Page::Overview, false))
        .child(item("pair", "plus", "Pair a Laptop", Page::Pair, nearby_pairable))
        .child(item("crossing", "sliders-horizontal", "Crossing & Input", Page::Crossing, false))
        .child(item("system", "shield-check", "Network & System", Page::System, false))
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
                        .child(format!("{}:{}", st.snap.lan_ip, st.snap.bound_port)),
                )
                .when(st.snap.ble_radio_active || st.snap.wfd_radio_active, |d| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.accent_text)
                            .child(match (st.snap.ble_radio_active, st.snap.wfd_radio_active) {
                                (true, true) => "BLE + Wi-Fi Direct P2P",
                                (false, true) => "Wi-Fi Direct P2P Ready",
                                _ => "BLE Proximity Active",
                            }),
                    )
                }),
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
                        .px(px(30.))
                        .pt(px(24.))
                        .pb(px(40.))
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(
                            div()
                                .w_full()
                                .max_w(px(980.))
                                .flex()
                                .flex_col()
                                .gap(px(22.))
                                .child(body),
                        ),
                ),
        )
        .into_any_element()
}

// =========================================================================
// Page 1: Overview & Interactive 3-Laptop Desk Arrangement
// =========================================================================

fn overview_page(p: &Pal, cx: &App) -> AnyElement {
    let snap = app(cx).snap.clone();
    let cfg = &snap.config;
    let paused = cfg.paused;

    let (hero_tone, hero_title, hero_sub) = if paused {
        (
            Tone::Warn,
            "Edge crossing is paused".to_string(),
            "Your mouse and keyboard stay locked to this Windows laptop until you resume.".to_string(),
        )
    } else if let Some(pid) = &snap.driving_peer {
        let name = cfg
            .peers
            .iter()
            .find(|x| &x.id == pid)
            .map(|x| x.display_name().to_string())
            .unwrap_or_else(|| "Remote Laptop".into());
        let rtt = snap
            .peer_status
            .get(pid)
            .and_then(|s| s.rtt_ms)
            .map(|m| format!(" · {m:.1} ms RTT"))
            .unwrap_or_default();
        (
            Tone::Accent,
            format!("Controlling {name}{rtt}"),
            format!(
                "Glide back across the return edge or double-tap {} to return input here.",
                trigger_vk_label(cfg.trigger_vk)
            ),
        )
    } else if let Some(pid) = &snap.driven_by_peer {
        let name = cfg
            .peers
            .iter()
            .find(|x| &x.id == pid)
            .map(|x| x.display_name().to_string())
            .unwrap_or_else(|| "Remote Laptop".into());
        (
            Tone::Info,
            format!("{name}'s keyboard & mouse are on this screen"),
            "Move the pointer to an edge to pass control onward, or click Take Back Local Control.".into(),
        )
    } else {
        (
            Tone::Ok,
            format!("Input is on {} (this laptop)", cfg.machine_name),
            "Push your pointer past an assigned screen edge to glide onto Laptop 2 or Laptop 3.".into(),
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
                .gap(px(4.))
                .child(h1(p, "Three-Laptop Workspace"))
                .child(sub(
                    p,
                    "Control up to three Windows laptops seamlessly from one keyboard and mouse.",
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
                        button("btn-home", p, Kind::Secondary, false, Some("corner-down-left"), Some("Bring Input Home"))
                            .on_click(|_, _, cx| send_cmd(cx, MeshCommand::BringInputHome)),
                    )
                })
                .child(
                    button(
                        "btn-pause",
                        p,
                        Kind::Secondary,
                        false,
                        Some(if paused { "play" } else { "pause" }),
                        Some(if paused { "Resume" } else { "Pause Crossing" }),
                    )
                    .on_click(move |_, _, cx| send_cmd(cx, MeshCommand::SetPaused(!paused))),
                )
                .child(
                    button("btn-pair-top", p, Kind::Primary, false, Some("plus"), Some("Pair a Laptop"))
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

    let desk_map = crate::canvas::spatial_layout_card(p, &snap, cx);
    let drop_hub = folder_drop_hub_card(p, &snap);
    let peers_section = paired_laptops_section(p, &snap);

    div()
        .flex()
        .flex_col()
        .gap(px(20.))
        .child(header)
        .child(status_banner)
        .child(desk_map)
        .child(drop_hub)
        .child(peers_section)
        .into_any_element()
}

fn folder_drop_hub_card(p: &Pal, snap: &crate::mesh::MeshSnapshot) -> Div {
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
        .unwrap_or_else(|| "paired laptop".into());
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
    let pid_pick = default_peer_id.clone();
    let edge_drag_on = snap.config.edge_folder_drag;
    let cur_dest = snap.config.beam_dest.as_str();

    let drop_zone = div()
        .id("folder-drop-zone")
        .mx(px(18.))
        .mt(px(14.))
        .mb(px(10.))
        .p(px(16.))
        .rounded(px(10.))
        .bg(p.code)
        .border_2()
        .border_color(p.line2)
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .drag_over::<ExternalPaths>(move |s, _, _, _| {
            s.border_color(pp.accent).bg(pp.accent_soft)
        })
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
                notify(
                    cx,
                    Tone::Ok,
                    format!("Beaming dropped folder/files to {pname_drop}…"),
                );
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
                        .size(px(38.))
                        .rounded(px(9.))
                        .bg(p.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("folder-up", 18., p.accent_text)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .child(format!(
                                    "Drop any Folder or Files here — or drag straight to a screen edge (-> {default_peer_name})"
                                )),
                        )
                        .child(muted(
                            p,
                            "Zero third-party tools: streams nested folders encrypted, saves to Desktop/Downloads, arms Ctrl+V & triggers a Windows notification",
                        )),
                ),
        )
        .child(
            button(
                "btn-pick-folder-hub",
                p,
                Kind::Secondary,
                false,
                Some("folder"),
                Some("Send Folder…"),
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
            let dir_badge = if item.sent_by_me {
                format!("Sent -> {}", item.peer_name)
            } else {
                format!("From {}", item.peer_name)
            };
            div()
                .px(px(18.))
                .py(px(9.))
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
                            15.,
                            pp.accent_text,
                        ))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(13.))
                                .child(item.title.clone()),
                        )
                        .child(pill(
                            &pp,
                            if item.sent_by_me { Tone::Neutral } else { Tone::Ok },
                            dir_badge,
                            !item.sent_by_me,
                        ))
                        .child(chip(
                            &pp,
                            format!(
                                "{} file{} · {}",
                                item.file_count,
                                if item.file_count == 1 { "" } else { "s" },
                                format_bytes(item.total_bytes)
                            ),
                        )),
                )
                .child(
                    button(
                        sid(format!("btn-open-rx-{i}")),
                        &pp,
                        Kind::Secondary,
                        true,
                        Some("external-link"),
                        Some("Open in Explorer"),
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
                .pt(px(15.))
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(h2(p, "Seamless Folder & File Drop (Desktop-to-Desktop)"))
                        .child(muted(
                            p,
                            "Drag folders to a screen edge, drop onto any laptop tile/card, or Ctrl+C -> glide -> Ctrl+V",
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .child(seg(
                            "beam-dest-seg",
                            p,
                            &[("desktop", "Save to Desktop"), ("downloads", "Downloads\\WinGlide")],
                            cur_dest,
                            Rc::new(|v, cx| {
                                let d = BeamDest::from_str_lossy(&v);
                                update_cfg(cx, move |c| c.beam_dest = d);
                            }),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .child(muted(p, "Edge Portal"))
                                .child(switch("sw-edge-drop", p, edge_drag_on).on_click(
                                    move |_, _, cx| {
                                        update_cfg(cx, move |c| c.edge_folder_drag = !edge_drag_on);
                                    },
                                )),
                        ),
                ),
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
                                "{} '{}' ({} files)",
                                if bm.sending {
                                    format!("Beaming to {}", bm.peer_name)
                                } else {
                                    format!("Receiving from {}", bm.peer_name)
                                },
                                bm.title,
                                bm.file_count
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

fn paired_laptops_section(p: &Pal, snap: &crate::mesh::MeshSnapshot) -> Div {
    let pp = *p;
    if snap.config.peers.is_empty() {
        return cardbox(p)
            .p(px(24.))
            .gap(px(10.))
            .items_start()
            .child(h2(p, "No Paired Laptops Yet"))
            .child(sub(
                p,
                "Install or copy winglide.exe onto your second and third Windows laptops, open Pair a Laptop, and enter the 6-digit code once.",
            ))
            .child(
                button("empty-pair-btn", p, Kind::Primary, false, Some("plus"), Some("Pair First Laptop"))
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
            let pid_send = peer.id.clone();
            let pid_allow = peer.id.clone();
            let pid_rm = peer.id.clone();
            let pid_jump = peer.id.clone();
            let pid_beam_drop = peer.id.clone();
            let pname_beam_drop = peer.display_name().to_string();
            let pid_beam_btn = peer.id.clone();
            let pid_mic_pull = peer.id.clone();
            let pname_mic_pull = peer.display_name().to_string();
            let send_on = peer.send_enabled;
            let allow_on = peer.allow_drive;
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
                .drag_over::<ExternalPaths>(move |s, _, _, _| {
                    s.border_color(pp.accent).bg(pp.accent_soft)
                })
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
                        notify(
                            cx,
                            Tone::Ok,
                            format!("Beaming dropped folder/files to {pname_beam_drop}…"),
                        );
                    }
                })
                .child(
                    div()
                        .px(px(18.))
                        .py(px(14.))
                        .border_b_1()
                        .border_color(pp.line)
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .size(px(34.))
                                        .rounded(px(9.))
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
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(8.))
                                                .child(
                                                    div()
                                                        .text_size(px(15.))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child(peer.display_name().to_string()),
                                                )
                                                .child(pill(&pp, badge_tone, st.status_text.clone(), true))
                                                .when(!st.transport_badge.is_empty(), |d| {
                                                    d.child(pill(&pp, Tone::Info, st.transport_badge.clone(), false))
                                                })
                                                .when_some(st.rtt_ms, |d, ms| {
                                                    d.child(chip(&pp, format!("{ms:.1} ms")))
                                                }),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_size(px(12.))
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
                                .gap(px(8.))
                                .when(st.connected_out || st.connected_in, |d| {
                                    d.child(
                                        button(
                                            sid(format!("pull-mic-{pid}")),
                                            &pp,
                                            Kind::Secondary,
                                            true,
                                            Some("mic"),
                                            Some("Use Mic Here"),
                                        )
                                        .on_click(move |_, _, cx| {
                                            send_cmd(
                                                cx,
                                                MeshCommand::RequestRemoteMic {
                                                    peer_id: pid_mic_pull.clone(),
                                                    mode: MicShareMode::AlwaysStream,
                                                },
                                            );
                                            notify(
                                                cx,
                                                Tone::Ok,
                                                format!(
                                                    "Requested {}'s microphone + selected shared mic",
                                                    pname_mic_pull
                                                ),
                                            );
                                        }),
                                    )
                                })
                                .when(st.connected_out, |d| {
                                    d.child(
                                        button(
                                            sid(format!("beam-folder-{pid}")),
                                            &pp,
                                            Kind::Secondary,
                                            true,
                                            Some("folder-up"),
                                            Some("Send Folder…"),
                                        )
                                        .on_click(move |_, _, cx| {
                                            let cmd_tx =
                                                cx.global::<crate::MeshGlobal>().0.cmd_tx.clone();
                                            let target = pid_beam_btn.clone();
                                            spawn_pick_folder_dialog(move |folder| {
                                                let _ = cmd_tx.send(MeshCommand::BeamPaths {
                                                    peer_id: target,
                                                    paths: vec![folder],
                                                    is_clipboard: false,
                                                });
                                            });
                                        }),
                                    )
                                })
                                .when(st.connected_out && st.accepts_input, |d| {
                                    d.child(
                                        button(
                                            sid(format!("jump-{pid}")),
                                            &pp,
                                            Kind::Secondary,
                                            true,
                                            Some("arrow-right"),
                                            Some("Send Input"),
                                        )
                                        .on_click(move |_, _, cx| {
                                            send_cmd(cx, MeshCommand::SendInputTo(pid_jump.clone()))
                                        }),
                                    )
                                })
                                .child(
                                    button(
                                        sid(format!("rm-{pid}")),
                                        &pp,
                                        Kind::Danger,
                                        true,
                                        Some("trash-2"),
                                        Some("Remove"),
                                    )
                                    .on_click(move |_, _, cx| {
                                        send_cmd(cx, MeshCommand::RemovePeer(pid_rm.clone()));
                                        notify(cx, Tone::Neutral, "Removed paired laptop");
                                    }),
                                ),
                        ),
                )
                .child({
                    let mut field_rows = vec![
                        field(
                            &pp,
                            "Screen Edge Position",
                            Some("Internal seams between this PC's own monitors always cross locally first"),
                            seg(
                                &format!("side-{pid}"),
                                &pp,
                                &[
                                    ("left", "Left"),
                                    ("right", "Right"),
                                    ("top", "Top"),
                                    ("bottom", "Bottom"),
                                    ("off", "Shortcut Only"),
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
                            vec![("all".into(), "All Outer Walls".into())];
                        for m_idx in 0..local_mon_count.max(peer.source_monitor.map(|i| i + 1).unwrap_or(1)) {
                            mon_choices.push((m_idx.to_string(), format!("Display {}", m_idx + 1)));
                        }
                        let mon_refs: Vec<(&str, &str)> = mon_choices
                            .iter()
                            .map(|(k, v)| (k.as_str(), v.as_str()))
                            .collect();
                        field_rows.push(
                            field(
                                &pp,
                                "Cross From Local Display",
                                Some("Restrict crossing to one physical monitor or allow any outer monitor wall"),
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
                    field_rows.push(
                        field(
                            &pp,
                            "Glide from this PC to that laptop",
                            Some("Allow this PC's keyboard and mouse to drive it"),
                            switch(sid(format!("sw-send-{pid}")), &pp, send_on).on_click(
                                move |_, _, cx| {
                                    send_cmd(
                                        cx,
                                        MeshCommand::SetPeerFlags {
                                            peer_id: pid_send.clone(),
                                            send_enabled: !send_on,
                                            allow_drive: allow_on,
                                        },
                                    );
                                },
                            ),
                        )
                        .into_any_element(),
                    );
                    field_rows.push(
                        field(
                            &pp,
                            "Allow that laptop to control this PC",
                            Some("Accept incoming keyboard, mouse, and clipboard from it"),
                            switch(sid(format!("sw-allow-{pid}")), &pp, allow_on).on_click(
                                move |_, _, cx| {
                                    send_cmd(
                                        cx,
                                        MeshCommand::SetPeerFlags {
                                            peer_id: pid_allow.clone(),
                                            send_enabled: send_on,
                                            allow_drive: !allow_on,
                                        },
                                    );
                                },
                            ),
                        )
                        .into_any_element(),
                    );
                    rows(&pp, field_rows)
                })
                .into_any_element()
        })
        .collect();

    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(h2(p, &format!("Paired Windows Laptops ({})", snap.config.peers.len())))
        .children(cards)
}

// =========================================================================
// Page 2: Pair a Laptop (6-Digit EKE Host + LAN Discovery + 3-Laptop Mesh Check)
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
        .min_w(px(340.))
        .p(px(20.))
        .gap(px(14.))
        .child(h2(p, "1. Show a 6-Digit Code Here"))
        .child(muted(
            p,
            "Click Show Code on this laptop, then enter the 6 digits on Laptop 2 (and repeat for Laptop 3).",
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
                    format!("Expires in {} s · Single-use EKE", code.seconds_left),
                    true,
                ))
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(12.))
                        .text_color(p.text3)
                        .child(format!("Address: {}:{}", snap.lan_ip, snap.bound_port)),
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
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .p(px(14.))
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
                                .child(muted(p, "This Laptop's LAN Address"))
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
                                    notify(cx, Tone::Ok, "Copied LAN address");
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
                        Some("Show 6-Digit Pairing Code"),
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
                format!("{}:{} · BLE {rssi}dBm · {prox}", n.host, n.port)
            } else if n.via_ble {
                format!("{}:{} · BLE Proximity", n.host, n.port)
            } else {
                format!("{}:{} · LAN Beacon", n.host, n.port)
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
                .child(
                    div().flex_none().child(if has_code {
                        pill(&pp, Tone::Accent, "Code Ready", true)
                    } else if n.via_ble {
                        pill(&pp, Tone::Info, "Nearby BLE", true)
                    } else {
                        pill(&pp, Tone::Neutral, "On LAN", false)
                    }),
                )
                .on_click(move |_, _, cx| {
                    let s = cx.global_mut::<AppState>();
                    s.join_host = h.clone();
                    s.join_port = prt.clone();
                    cx.refresh_windows();
                })
                .into_any_element()
        })
        .collect();

    let can_join = !draft_host.trim().is_empty() && draft_pin.trim().chars().filter(|c| c.is_ascii_digit()).count() == 6;

    let join_card = cardbox(p)
        .flex_1()
        .min_w(px(340.))
        .p(px(20.))
        .gap(px(12.))
        .child(h2(p, "2. Enter Another Laptop's Code"))
        .child(muted(
            p,
            "Click a laptop discovered via Bluetooth LE proximity or Wi-Fi/Ethernet, then enter its 6-digit code.",
        ))
        .when(!nearby_rows.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(muted(p, "Nearby Windows Laptops (BLE Proximity & LAN)"))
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
                        .child(muted(p, "Host IPv4"))
                        .child(input_el(&host_in, true)),
                )
                .child(
                    div()
                        .w(px(96.))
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
                .child(muted(p, "6-Digit Code Shown on Other Laptop"))
                .child(input_el(&pin_in, true)),
        )
        .child(
            button("btn-do-join", p, Kind::Primary, false, Some("check"), Some("Pair Laptop Now"))
                .when(!can_join, |d| d.opacity(0.45))
                .when(can_join, |d| {
                    d.on_click(|_, _, cx| {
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
                }),
        );

    // 3-Laptop Mesh Readiness Advisor
    let peers = &snap.config.peers;
    let mesh_banner = if peers.len() >= 2 {
        let p1 = &peers[0];
        let p2 = &peers[1];
        let cross_linked =
            p1.paired_with.contains(&p2.id) || p2.paired_with.contains(&p1.id);
        if cross_linked {
            banner(
                p,
                Tone::Ok,
                "circle-check",
                "Full 3-Laptop Mesh Verified!",
                &format!(
                    "{}, {}, and {} are all paired with each other — you can glide across all three laptops from any keyboard.",
                    snap.config.machine_name,
                    p1.display_name(),
                    p2.display_name()
                ),
            )
        } else {
            banner(
                p,
                Tone::Warn,
                "info",
                "One More Pairing Completes Your 3-Laptop Chain",
                &format!(
                    "This PC is paired with {} and {}. Also pair {} directly with {} once so any laptop can hop straight across all three screens.",
                    p1.display_name(),
                    p2.display_name(),
                    p1.display_name(),
                    p2.display_name()
                ),
            )
        }
    } else {
        banner(
            p,
            Tone::Info,
            "info",
            "How 3-Laptop Chaining Works",
            "For 3 laptops (Left · Center · Right), pair each pair once (3 quick 6-digit codes total). Every keystroke then travels over a direct end-to-end encrypted ChaCha20-Poly1305 link with zero relay lag.",
        )
    };

    div()
        .flex()
        .flex_col()
        .gap(px(20.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(h1(p, "Pair a Windows Laptop"))
                .child(sub(
                    p,
                    "Zero cloud accounts — 6-digit Encrypted Key Exchange derives a 256-bit key directly over your LAN.",
                )),
        )
        .when_some(snap.pair_notice.clone(), |d, (ok, msg)| {
            d.child(banner(
                p,
                if ok { Tone::Ok } else { Tone::Err },
                if ok { "circle-check" } else { "circle-alert" },
                if ok { "Pairing Status" } else { "Pairing Error" },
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
        .child(mesh_banner)
        .into_any_element()
}

// =========================================================================
// Page 3: Crossing, Trigger Shortcut, Clipboard & Edge Glow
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
    let spd_str = if cfg.pointer_speed < 0.58 {
        "0.45"
    } else if cfg.pointer_speed < 0.85 {
        "0.7"
    } else if cfg.pointer_speed < 1.18 {
        "1.0"
    } else if cfg.pointer_speed < 1.55 {
        "1.35"
    } else if cfg.pointer_speed < 2.1 {
        "1.75"
    } else {
        "2.5"
    };

    let trig_opts: Vec<(&str, &str)> = TRIGGER_VK_CHOICES
        .iter()
        .map(|(vk, lbl)| {
            let code = match *vk {
                0xA3 => "rctrl",
                0xA5 => "ralt",
                0xA1 => "rshift",
                0x91 => "scroll",
                _ => "pause",
            };
            (code, *lbl)
        })
        .collect();
    let cur_trig = match cfg.trigger_vk {
        0xA5 => "ralt",
        0xA1 => "rshift",
        0x91 => "scroll",
        0x13 => "pause",
        _ => "rctrl",
    };

    let drag_on = cfg.block_while_dragging;
    let fs_on = cfg.hold_fullscreen;
    let cb_on = cfg.clipboard_sync;
    let sc_on = cfg.shortcut_enabled;
    let glow_on = cfg.edge_glow;
    let nat_on = cfg.natural_scroll;
    let dpi_on = cfg.dpi_aware_pointer;
    let rx_mic_on = cfg.allow_remote_mic;
    let auto_def_mic_on = cfg.auto_default_remote_mic;
    let mic_target_cur = if cfg.mic_output_target == "headphones_monitor" {
        "headphones_monitor"
    } else {
        "auto"
    };
    let detected_vcable = snap.audio_inventory.detected_virtual_cable.clone();
    let vmic_cap_id = snap.audio_inventory.virtual_mic_capture_id.clone();
    let vmic_cap_name = snap.audio_inventory.virtual_mic_capture_name.clone();
    let vmic_is_def = snap.audio_inventory.virtual_mic_is_default;
    let remote_peer_entry = snap
        .driven_by_peer
        .as_ref()
        .or(snap.driving_peer.as_ref())
        .and_then(|id| snap.config.peers.iter().find(|pr| &pr.id == id))
        .or_else(|| snap.config.peers.first());
    let remote_peer_for_mic = remote_peer_entry
        .map(|pr| pr.display_name().to_string())
        .unwrap_or_else(|| "Remote-PC".into());
    let remote_peer_id_for_mic = remote_peer_entry
        .map(|pr| pr.id.clone())
        .unwrap_or_default();

    // Build source microphone selector choices (`Windows Default` + up to 2 physical mics)
    let mut src_mic_owned: Vec<(String, String)> = vec![(
        "default".into(),
        if snap.audio_inventory.default_mic_name.is_empty() {
            "Windows Default Mic".into()
        } else {
            let short: String = snap.audio_inventory.default_mic_name.chars().take(24).collect();
            format!("Default ({short})")
        },
    )];
    for dev in snap
        .audio_inventory
        .input_devices
        .iter()
        .filter(|n| !crate::audio_bridge::is_virtual_cable_name(n))
        .take(2)
    {
        let label: String = dev.chars().take(22).collect();
        src_mic_owned.push((dev.clone(), label));
    }
    if cfg.mic_input_source != "default"
        && !src_mic_owned.iter().any(|(k, _)| k == &cfg.mic_input_source)
    {
        let label: String = cfg.mic_input_source.chars().take(22).collect();
        src_mic_owned.push((cfg.mic_input_source.clone(), label));
    }
    let src_mic_refs: Vec<(&str, &str)> = src_mic_owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    let mic_level_pct = if snap.mic_tx_active {
        snap.mic_tx_level
    } else if snap.mic_rx_active {
        snap.mic_rx_level
    } else {
        0
    };
    let cpl_status_label = if let Some(ref vname) = vmic_cap_name {
        if vmic_is_def {
            format!("Control Panel Recording Default: {vname}")
        } else {
            format!("Available in Control Panel (mmsys.cpl): {vname}")
        }
    } else if let Some(ref vc) = detected_vcable {
        format!("Virtual Cable Ready: {vc}")
    } else {
        format!(
            "Click Setup below to add 'WinGlide Mic ({remote_peer_for_mic})' to Control Panel -> Sound -> Recording"
        )
    };

    div()
        .flex()
        .flex_col()
        .gap(px(20.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(h1(p, "Crossing, Mouse DPI & Microphone Sharing"))
                .child(sub(
                    p,
                    "Sub-millisecond binary input, high-DPI mouse & screen calibration, and live 24 kHz microphone sharing across laptops.",
                )),
        )
        .child(
            cardbox(p).child(rows(
                p,
                vec![
                    field(
                        p,
                        "Match Screen DPI Across Laptops",
                        Some("Auto-scales cursor speed across mixed-DPI screens (e.g. 100% 1080p <-> 150%/200% 4K) via GetDpiForMonitor"),
                        switch("sw-dpi-match", p, dpi_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.dpi_aware_pointer = !dpi_on);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Mouse DPI / Sensitivity Multiplier",
                        Some("Lower for 1600–3200+ DPI gaming mice; raise for touchpads or wide multi-monitor setups"),
                        seg(
                            "ptr-spd",
                            p,
                            &[
                                ("0.45", "0.45×"),
                                ("0.7", "0.7×"),
                                ("1.0", "1.0×"),
                                ("1.35", "1.35×"),
                                ("1.75", "1.75×"),
                                ("2.5", "2.5×"),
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
                        "Edge Push Resistance",
                        Some("Prevents accidental jumps when clicking scrollbars or the × close button"),
                        seg(
                            "res-px",
                            p,
                            &[
                                ("0", "Instant (0 px)"),
                                ("60", "Light (60 px)"),
                                ("120", "Balanced (120 px)"),
                                ("220", "Firm (220 px)"),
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
                        "Reverse (Natural) Remote Scroll",
                        Some("Invert wheel direction when scrolling on remote laptops"),
                        switch("sw-nat", p, nat_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.natural_scroll = !nat_on);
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
                        "Share This Laptop's Microphone (24 kHz Live)",
                        Some("Follow Cursor streams your mic to whichever laptop you are controlling; Always Stream broadcasts continuously"),
                        seg(
                            "mic-share-mode",
                            p,
                            &[
                                ("off", "Off"),
                                ("follow_cursor", "Follow Cursor"),
                                ("always_stream", "Always Stream"),
                            ],
                            cfg.mic_share_mode.as_str(),
                            Rc::new(|v, cx| {
                                let m = MicShareMode::from_str_lossy(&v);
                                update_cfg(cx, move |c| c.mic_share_mode = m);
                            }),
                        ),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Source Microphone on This Laptop",
                        Some("Select Windows Default Mic or lock WinGlide to a specific headset/USB microphone"),
                        seg(
                            "mic-src-select",
                            p,
                            &src_mic_refs,
                            &cfg.mic_input_source,
                            Rc::new(|v, cx| {
                                update_cfg(cx, move |c| c.mic_input_source = v.clone());
                            }),
                        ),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Receive Remote Laptop Microphone & Auto-Select Default",
                        Some("Automatically sets the shared virtual mic as Windows' Default Microphone in Control Panel while receiving"),
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .child(switch("sw-rx-mic", p, rx_mic_on).on_click(move |_, _, cx| {
                                update_cfg(cx, move |c| c.allow_remote_mic = !rx_mic_on);
                            }))
                            .child(muted(p, "Auto-Default"))
                            .child(switch("sw-auto-def-mic", p, auto_def_mic_on).on_click(
                                move |_, _, cx| {
                                    update_cfg(cx, move |c| {
                                        c.auto_default_remote_mic = !auto_def_mic_on
                                    });
                                },
                            )),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Incoming Mic Audio Routing (Anti-Echo Protected)",
                        Some("Routes strictly into the Control Panel Virtual Mic (Zoom, Teams, Discord) — never plays out loud on laptop speakers"),
                        seg(
                            "mic-out-target",
                            p,
                            &[
                                ("auto", "Virtual Mic Only (Zero Echo)"),
                                ("headphones_monitor", "Headphones Monitor"),
                            ],
                            mic_target_cur,
                            Rc::new(|v, cx| {
                                update_cfg(cx, move |c| c.mic_output_target = v.clone());
                            }),
                        ),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Windows Control Panel Shared Mic (mmsys.cpl)",
                        Some(&cpl_status_label),
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .w(px(76.))
                                    .h(px(8.))
                                    .rounded_full()
                                    .bg(p.code)
                                    .border_1()
                                    .border_color(p.line2)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(px((mic_level_pct as f32 * 0.74).clamp(0.0, 74.0)))
                                            .rounded_full()
                                            .bg(p.green),
                                    ),
                            )
                            .when(!remote_peer_id_for_mic.is_empty(), |d| {
                                let pull_pid = remote_peer_id_for_mic.clone();
                                let pull_nm = remote_peer_for_mic.clone();
                                d.child(
                                    button(
                                        "btn-pull-peer-mic",
                                        p,
                                        Kind::Primary,
                                        true,
                                        Some("mic"),
                                        Some(&format!("Use {pull_nm}'s Mic Here")),
                                    )
                                    .on_click(move |_, _, cx| {
                                        send_cmd(
                                            cx,
                                            MeshCommand::RequestRemoteMic {
                                                peer_id: pull_pid.clone(),
                                                mode: MicShareMode::AlwaysStream,
                                            },
                                        );
                                        notify(
                                            cx,
                                            Tone::Ok,
                                            format!(
                                                "Activated {pull_nm}'s microphone & selected Control Panel shared mic"
                                            ),
                                        );
                                    }),
                                )
                            })
                            .when_some(vmic_cap_id.clone(), |d, ep_id| {
                                if vmic_is_def {
                                    d.child(pill(p, Tone::Ok, "Default Mic", true))
                                } else {
                                    d.child(
                                        button(
                                            "btn-set-def-mic",
                                            p,
                                            Kind::Secondary,
                                            true,
                                            Some("check"),
                                            Some("Set Default Mic"),
                                        )
                                        .on_click(move |_, _, cx| {
                                            send_cmd(
                                                cx,
                                                MeshCommand::SetWindowsDefaultMic(ep_id.clone()),
                                            );
                                            notify(
                                                cx,
                                                Tone::Ok,
                                                "Set shared virtual mic as Windows Default Microphone",
                                            );
                                        }),
                                    )
                                }
                            })
                            .child({
                                let peer_nm = remote_peer_for_mic.clone();
                                button(
                                    "btn-name-cpl-mic",
                                    p,
                                    Kind::Secondary,
                                    true,
                                    Some("mic"),
                                    Some(if vmic_cap_name.is_some() {
                                        "Rename for Peer"
                                    } else {
                                        "Setup Control Panel Mic"
                                    }),
                                )
                                .on_click(move |_, _, cx| {
                                    match provision_named_control_panel_mic(&peer_nm) {
                                        Ok(lbl) => {
                                            send_cmd(cx, MeshCommand::RefreshAudioInventory);
                                            notify(
                                                cx,
                                                Tone::Ok,
                                                format!("Configuring '{lbl}' in Sound Control Panel…"),
                                            );
                                        }
                                        Err(e) => notify(cx, Tone::Err, e),
                                    }
                                })
                            })
                            .child(
                                button(
                                    "btn-open-mmsys",
                                    p,
                                    Kind::Ghost,
                                    true,
                                    Some("external-link"),
                                    Some("Control Panel"),
                                )
                                .on_click(|_, _, _| open_sound_control_panel_recording()),
                            ),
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
                        "Hold Edge While Dragging",
                        Some("Never switch laptops while holding a mouse button to drag windows or text"),
                        switch("sw-drag", p, drag_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.block_while_dragging = !drag_on);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Hold Edge in Fullscreen Apps & Games",
                        Some("Keep pointer inside fullscreen games or videos (keyboard shortcut still works)"),
                        switch("sw-fs", p, fs_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.hold_fullscreen = !fs_on);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Sync Clipboard on Crossing",
                        Some("Non-blocking background sync of text (256 KB) and images (4 MB) via GetClipboardSequenceNumber"),
                        switch("sw-cb", p, cb_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.clipboard_sync = !cb_on);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Keyboard Switch Shortcut",
                        Some("Switch laptops or bring input home without moving the mouse"),
                        switch("sw-sc", p, sc_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.shortcut_enabled = !sc_on);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Trigger Key & Action",
                        Some("Emergency local rescue Ctrl+Alt+Home is always active regardless"),
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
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
                                        "scroll" => 0x91,
                                        "pause" => 0x13,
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
                        "Edge Glow & Accent Color",
                        Some("Click-through border light that tracks push pressure and flashes on landing"),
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
// Page 4: Network, Startup, Firewall Helper & Live Diagnostics Log
// =========================================================================

fn system_page(p: &Pal, window: &mut Window, cx: &mut App) -> AnyElement {
    let snap = app(cx).snap.clone();
    let autostart = app(cx).autostart;
    let draft_name = app(cx).name_draft.clone();
    let fw_cmd = firewall_powershell_command(snap.bound_port);
    let fw_copy = fw_cmd.clone();
    let direct_on = snap.config.auto_direct_link;
    let ble_on = snap.config.ble_discovery;
    let fast_port = if snap.fast_udp_port > 0 {
        snap.fast_udp_port
    } else {
        snap.bound_port.saturating_add(1)
    };

    let name_in = text_input(
        window,
        cx,
        "machine-name",
        &draft_name,
        "Windows Laptop Name",
        Rc::new(|v, cx| {
            cx.global_mut::<AppState>().name_draft = v;
        }),
    );

    let storage_mode = if config::is_portable_mode() {
        "Portable folder beside winglide.exe"
    } else {
        "%LOCALAPPDATA%\\winglide"
    };

    div()
        .flex()
        .flex_col()
        .gap(px(20.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(h1(p, "Continuity Radios, Network & Windows Integration"))
                .child(sub(
                    p,
                    "Mac-style Bluetooth LE proximity discovery, concurrent Wi-Fi Direct P2P, and sub-ms AC_VO Direct UDP fast-lane.",
                )),
        )
        .child(
            cardbox(p).child(rows(
                p,
                vec![
                    field(
                        p,
                        "Auto Direct Boost (Wi-Fi Direct P2P + AC_VO UDP Fast-Lane)",
                        Some("Upgrades paired laptops to Windows' concurrent Wi-Fi Direct Virtual Adapter + DSCP EF voice-queue UDP (keeps internet active)"),
                        switch("sw-direct-boost", p, direct_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.auto_direct_link = !direct_on);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Bluetooth LE Proximity Discovery & IP Auto-Heal",
                        Some("Broadcasts & scans 23-byte BLE beacons with RSSI distance (-dBm) so nearby laptops pair & reconnect even under AP Isolation"),
                        switch("sw-ble-disc", p, ble_on).on_click(move |_, _, cx| {
                            update_cfg(cx, move |c| c.ble_discovery = !ble_on);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Live Continuity Radio Status",
                        Some("Multi-path probes every 1.4 s automatically lock onto the lowest-microsecond wireless or wired path"),
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .child(pill(
                                p,
                                if snap.ble_radio_active { Tone::Ok } else { Tone::Neutral },
                                if snap.ble_radio_active {
                                    "BLE Radar Active"
                                } else {
                                    "BLE Standby"
                                },
                                snap.ble_radio_active,
                            ))
                            .child(pill(
                                p,
                                if snap.wfd_radio_active { Tone::Info } else { Tone::Neutral },
                                if snap.wfd_radio_active && !snap.wfd_ssid.is_empty() {
                                    format!("Wi-Fi Direct: {}", snap.wfd_ssid)
                                } else if snap.wfd_radio_active {
                                    "Wi-Fi Direct P2P".into()
                                } else {
                                    "WFD Standby".into()
                                },
                                snap.wfd_radio_active,
                            ))
                            .child(chip(p, format!("UDP Fast :{fast_port} · AC_VO"))),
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
                        "This Laptop's Name",
                        Some("Shown to your other Windows laptops during discovery and pairing"),
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(div().w(px(220.)).child(input_el(&name_in, false)))
                            .child(
                                button("btn-save-name", p, Kind::Secondary, false, Some("check"), Some("Save"))
                                    .on_click(|_, _, cx| {
                                        let nm = app(cx).name_draft.trim().to_string();
                                        if !nm.is_empty() {
                                            update_cfg(cx, move |c| c.machine_name = nm.clone());
                                            notify(cx, Tone::Ok, "Saved laptop name");
                                        }
                                    }),
                            ),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "LAN Endpoint",
                        Some("Single port handles UDP discovery, 6-digit pairing, and ChaCha20-Poly1305 links"),
                        chip(p, format!("{}:{} (TCP + UDP)", snap.lan_ip, snap.bound_port)),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Start at Windows Sign-In",
                        Some("Launch silently in the system tray when you sign in to Windows"),
                        switch("sw-autostart", p, autostart).on_click(|_, _, cx| {
                            crate::toggle_autostart(cx);
                        }),
                    )
                    .into_any_element(),
                    field(
                        p,
                        "Window Appearance",
                        None,
                        seg(
                            "app-theme",
                            p,
                            &[
                                ("system", "Match Windows"),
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
                        "Settings Storage",
                        Some(storage_mode),
                        button("btn-open-dir", p, Kind::Secondary, true, None, Some("Open Folder"))
                            .on_click(|_, _, _| config::open_folder(&config::data_dir())),
                    )
                    .into_any_element(),
                ],
            )),
        )
        .child(
            cardbox(p)
                .p(px(18.))
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(h2(p, "Windows Firewall Private-LAN Rule"))
                        .child(
                            button(
                                "btn-copy-fw",
                                p,
                                Kind::Secondary,
                                true,
                                Some("terminal"),
                                Some("Copy PowerShell Command"),
                            )
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(fw_copy.clone()));
                                notify(cx, Tone::Ok, "Copied Administrator PowerShell firewall command");
                            }),
                        ),
                )
                .child(muted(
                    p,
                    "If another laptop cannot connect, ensure your Wi-Fi/Ethernet network is set to Private and run this once in an elevated PowerShell:",
                ))
                .child(code_block(p, std::iter::once(fw_cmd))),
        )
        .child(
            cardbox(p)
                .p(px(18.))
                .gap(px(10.))
                .child(h2(p, "This Laptop Activity Log (winglide.log)"))
                .child(code_block(p, snap.logs.iter().cloned())),
        )
        .children(snap.peer_diags.values().map(|diag| {
            let vmic = diag
                .virtual_mic_name
                .as_deref()
                .unwrap_or("No virtual mic installed");
            let summary = format!(
                "v{} · Mic Share: {} · TX={} · RX={} · Default Mic: {} · Virtual Mic: {}{}",
                diag.version,
                diag.mic_share_mode,
                if diag.mic_tx_active { "LIVE" } else { "idle" },
                if diag.mic_rx_active { "LIVE" } else { "idle" },
                if diag.default_mic_name.is_empty() {
                    "none"
                } else {
                    &diag.default_mic_name
                },
                vmic,
                if diag.virtual_mic_is_default {
                    " (DEFAULT)"
                } else {
                    ""
                }
            );
            cardbox(p)
                .p(px(18.))
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(h2(
                            p,
                            &format!("Connected Laptop Diagnostics: {}", diag.machine_name),
                        ))
                        .child(pill(
                            p,
                            if diag.mic_tx_active || diag.virtual_mic_is_default {
                                Tone::Ok
                            } else {
                                Tone::Info
                            },
                            format!("Mic Mode: {}", diag.mic_share_mode),
                            true,
                        )),
                )
                .child(muted(p, &summary))
                .child(code_block(p, diag.logs.iter().cloned()))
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
        .min_w(px(250.))
        .max_w(px(420.))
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

fn close_hint_dialog(p: &Pal) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(rgba(0x0000008c)),
        )
        .child(
            div()
                .id("close-hint-modal")
                .occlude()
                .w(px(430.))
                .p(px(20.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .bg(p.bg)
                .border_1()
                .border_color(p.line2)
                .rounded(px(12.))
                .shadow_lg()
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("WinGlide keeps running in the system tray"),
                )
                .child(
                    div()
                        .text_size(px(13.5))
                        .text_color(p.text2)
                        .child("Closing this window leaves edge crossing active in your Windows taskbar tray. Click the tray icon anytime to reopen, or choose Quit WinGlide."),
                )
                .child(
                    div()
                        .pt(px(6.))
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            button("ch-quit", p, Kind::Secondary, true, None, Some("Quit WinGlide"))
                                .on_click(|_, win, cx| close_main_window(win, cx, true)),
                        )
                        .child(
                            button("ch-hide", p, Kind::Primary, true, None, Some("Keep in Tray"))
                                .on_click(|_, win, cx| close_main_window(win, cx, false)),
                        ),
                ),
        )
        .into_any_element()
}
