//! Interactive 2D Spatial Layout & Multi-Connector Canvas for WinGlide.
//!
//! Draws This PC's physical monitors proportionally in the center with 4-way directional
//! connector ports (`Up / Top`, `Down / Bottom`, `Left`, `Right` — automatically suppressing
//! internal local seams between This PC's own displays), glowing connector bridges with RTT
//! badges, magnetic drag-and-drop laptop tiles, click-to-dock port buttons, and 1-click
//! programmatic layout presets (`Row`, `Stacked`, `L-Desk`).

use crate::config::PeerEntry;
use crate::edge::{MonitorRect, Side, at_outer_edge_scoped};
use crate::mesh::{MeshCommand, MeshSnapshot};
use crate::ui::*;
use crate::{AppState, Page, app, go, notify, send_cmd};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub const CANVAS_W: f32 = 780.0;
pub const CANVAS_H: f32 = 440.0;
pub const PEER_TILE_W: f32 = 208.0;
pub const PEER_TILE_H: f32 = 120.0;
/// Height of the proportional mini-map of a paired laptop's own screens inside its tile.
const SCREENS_AREA_H: f32 = 52.0;
const SNAP_GAP_X: f32 = 40.0;
const SNAP_GAP_Y: f32 = 30.0;
const MAGNET_RADIUS: f32 = 140.0;

#[derive(Clone, Debug, PartialEq)]
pub struct DragSession {
    pub peer_id: String,
    pub start_mouse: (f32, f32),
    pub start_tile: (f32, f32),
    pub cur_tile: (f32, f32),
    pub snap_target: Option<SnapTarget>,
    pub moved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapTarget {
    Port {
        side: Side,
        monitor_idx: usize,
        multi_mon: bool,
    },
    Undocked,
}

#[derive(Clone, Copy, Debug)]
pub struct ScreenBox {
    pub monitor_idx: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub phys: MonitorRect,
}

#[derive(Clone, Copy, Debug)]
pub struct ConnectorSlot {
    pub side: Side,
    pub monitor_idx: usize,
    pub multi_mon: bool,
    /// Bezel port coordinates `(x, y)` on This PC's monitor edge.
    pub port_pt: (f32, f32),
    /// Top-left `(x, y)` where a `PEER_TILE_W x PEER_TILE_H` laptop card docks cleanly.
    pub tile_origin: (f32, f32),
}

impl ConnectorSlot {
    pub fn tile_center(&self) -> (f32, f32) {
        (
            self.tile_origin.0 + PEER_TILE_W * 0.5,
            self.tile_origin.1 + PEER_TILE_H * 0.5,
        )
    }

    pub fn peer_port_pt(&self) -> (f32, f32) {
        let (tx, ty) = self.tile_origin;
        match self.side {
            Side::Left => (tx + PEER_TILE_W, ty + PEER_TILE_H * 0.5),
            Side::Right => (tx, ty + PEER_TILE_H * 0.5),
            Side::Top => (tx + PEER_TILE_W * 0.5, ty + PEER_TILE_H),
            Side::Bottom => (tx + PEER_TILE_W * 0.5, ty),
        }
    }

    pub fn direction_arrow(&self) -> &'static str {
        match self.side {
            Side::Top => "Up",
            Side::Bottom => "Down",
            Side::Left => "Left",
            Side::Right => "Right",
        }
    }
}

/// Lay out This PC's physical monitors proportionally inside the center safe zone of the canvas,
/// leaving generous room on all 4 sides (`Top`, `Bottom`, `Left`, `Right`) for docked laptops!
pub fn layout_center_monitors(monitors: &[MonitorRect]) -> Vec<ScreenBox> {
    let fallback = [MonitorRect::primary_fallback()];
    let mons = if monitors.is_empty() { &fallback } else { monitors };
    let union = MonitorRect::union(mons);

    // Center safe box: max 252 x 104 px so Top/Bottom/Left/Right peer tiles + cables fit cleanly!
    let max_w = if mons.len() > 1 { 252.0 } else { 168.0 };
    let max_h = 104.0;
    let scale = (max_w / union.width.max(1) as f32)
        .min(max_h / union.height.max(1) as f32)
        .clamp(0.015, 0.12);

    let total_w = union.width as f32 * scale;
    let total_h = union.height as f32 * scale;
    let origin_x = (CANVAS_W - total_w) * 0.5;
    let origin_y = (CANVAS_H - total_h) * 0.5;

    mons.iter()
        .enumerate()
        .map(|(i, m)| ScreenBox {
            monitor_idx: i,
            x: origin_x + (m.x - union.x) as f32 * scale,
            y: origin_y + (m.y - union.y) as f32 * scale,
            w: (m.width as f32 * scale).max(74.0),
            h: (m.height as f32 * scale).max(68.0),
            phys: *m,
        })
        .collect()
}

/// Build all exposed external 4-way (`Up`, `Down`, `Left`, `Right`) connector slots around This PC's
/// monitor cluster, suppressing internal walls where two of This PC's own monitors touch!
pub fn build_connector_slots(monitors: &[MonitorRect], boxes: &[ScreenBox]) -> Vec<ConnectorSlot> {
    let fallback = [MonitorRect::primary_fallback()];
    let mons = if monitors.is_empty() { &fallback } else { monitors };
    let multi = mons.len() > 1;
    let mut slots = Vec::new();

    for b in boxes {
        let m = b.phys;
        let mid_phys_x = m.x + m.width / 2;
        let mid_phys_y = m.y + m.height / 2;

        for side in [Side::Left, Side::Right, Side::Top, Side::Bottom] {
            let probe = match side {
                Side::Left => (m.x, mid_phys_y),
                Side::Right => (m.right(), mid_phys_y),
                Side::Top => (mid_phys_x, m.y),
                Side::Bottom => (mid_phys_x, m.bottom()),
            };
            if !at_outer_edge_scoped(mons, probe, side, Some(b.monitor_idx)) {
                continue;
            }

            let (port_pt, tile_origin) = match side {
                Side::Left => (
                    (b.x, b.y + b.h * 0.5),
                    (
                        (b.x - SNAP_GAP_X - PEER_TILE_W).max(14.0),
                        (b.y + b.h * 0.5 - PEER_TILE_H * 0.5).clamp(14.0, CANVAS_H - PEER_TILE_H - 14.0),
                    ),
                ),
                Side::Right => (
                    (b.x + b.w, b.y + b.h * 0.5),
                    (
                        (b.x + b.w + SNAP_GAP_X).min(CANVAS_W - PEER_TILE_W - 14.0),
                        (b.y + b.h * 0.5 - PEER_TILE_H * 0.5).clamp(14.0, CANVAS_H - PEER_TILE_H - 14.0),
                    ),
                ),
                Side::Top => (
                    (b.x + b.w * 0.5, b.y),
                    (
                        (b.x + b.w * 0.5 - PEER_TILE_W * 0.5).clamp(14.0, CANVAS_W - PEER_TILE_W - 14.0),
                        (b.y - SNAP_GAP_Y - PEER_TILE_H).max(12.0),
                    ),
                ),
                Side::Bottom => (
                    (b.x + b.w * 0.5, b.y + b.h),
                    (
                        (b.x + b.w * 0.5 - PEER_TILE_W * 0.5).clamp(14.0, CANVAS_W - PEER_TILE_W - 14.0),
                        (b.y + b.h + SNAP_GAP_Y).min(CANVAS_H - PEER_TILE_H - 12.0),
                    ),
                ),
            };

            slots.push(ConnectorSlot {
                side,
                monitor_idx: b.monitor_idx,
                multi_mon: multi,
                port_pt,
                tile_origin,
            });
        }
    }
    slots
}

/// Find which connector slot a resting `PeerEntry` docks to (or parked bottom-left/bottom-right if `side == None`).
pub fn resolve_peer_slot(
    peer: &PeerEntry,
    unassigned_rank: usize,
    slots: &[ConnectorSlot],
) -> (Option<ConnectorSlot>, (f32, f32)) {
    if let Some(side) = peer.side {
        // Exact `(side, source_monitor)` match first, otherwise outermost monitor on `side`
        let chosen = if let Some(req_m) = peer.source_monitor {
            slots
                .iter()
                .copied()
                .find(|s| s.side == side && s.monitor_idx == req_m)
        } else {
            None
        }
        .or_else(|| {
            let candidates: Vec<ConnectorSlot> =
                slots.iter().copied().filter(|s| s.side == side).collect();
            match side {
                Side::Left => candidates.into_iter().min_by(|a, b| a.port_pt.0.total_cmp(&b.port_pt.0)),
                Side::Right => candidates.into_iter().max_by(|a, b| a.port_pt.0.total_cmp(&b.port_pt.0)),
                Side::Top => candidates.into_iter().min_by(|a, b| a.port_pt.1.total_cmp(&b.port_pt.1)),
                Side::Bottom => candidates.into_iter().max_by(|a, b| a.port_pt.1.total_cmp(&b.port_pt.1)),
            }
        });
        if let Some(slot) = chosen {
            return (Some(slot), slot.tile_origin);
        }
    }
    // Parked in the Shortcut-Only corner dock
    let px = CANVAS_W - PEER_TILE_W - 16.0;
    let py = (CANVAS_H - PEER_TILE_H - 72.0 - (unassigned_rank as f32 * (PEER_TILE_H + 10.0))).max(14.0);
    (None, (px, py))
}

/// Solve magnetic snap target for a dragged tile at `tile_origin`.
pub fn solve_magnetic_snap(tile_origin: (f32, f32), slots: &[ConnectorSlot]) -> Option<SnapTarget> {
    let cx = tile_origin.0 + PEER_TILE_W * 0.5;
    let cy = tile_origin.1 + PEER_TILE_H * 0.5;

    // Check Shortcut-Only corner dock first if dragged far into bottom-right corner
    let dock_cx = CANVAS_W - PEER_TILE_W * 0.5 - 16.0;
    let dock_cy = CANVAS_H - PEER_TILE_H * 0.5 - 14.0;
    let dist_dock = (cx - dock_cx).hypot(cy - dock_cy);

    let best_port = slots
        .iter()
        .map(|s| {
            let (sx, sy) = s.tile_center();
            let d = (cx - sx).hypot(cy - sy);
            (d, *s)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));

    if let Some((d, slot)) = best_port
        && d <= MAGNET_RADIUS
        && (d <= dist_dock || dist_dock > 95.0)
    {
        return Some(SnapTarget::Port {
            side: slot.side,
            monitor_idx: slot.monitor_idx,
            multi_mon: slot.multi_mon,
        });
    }

    if dist_dock <= 110.0 {
        return Some(SnapTarget::Undocked);
    }
    None
}

fn commit_snap(cx: &mut App, peer_id: &str, target: SnapTarget) {
    match target {
        SnapTarget::Port {
            side,
            monitor_idx,
            multi_mon,
        } => {
            let scope = if multi_mon { Some(monitor_idx) } else { None };
            if let Some(p) = cx
                .global_mut::<AppState>()
                .snap
                .config
                .peers
                .iter_mut()
                .find(|p| p.id == peer_id)
            {
                p.side = Some(side);
                p.source_monitor = scope;
            }
            send_cmd(
                cx,
                MeshCommand::AssignSide {
                    peer_id: peer_id.to_string(),
                    side: Some(side),
                },
            );
            send_cmd(
                cx,
                MeshCommand::AssignPeerMonitor {
                    peer_id: peer_id.to_string(),
                    source_monitor: scope,
                },
            );
            let disp_suffix = if multi_mon {
                format!(" (Display {})", monitor_idx + 1)
            } else {
                String::new()
            };
            notify(
                cx,
                Tone::Ok,
                format!("Connected laptop to {} port{}", side.title(), disp_suffix),
            );
        }
        SnapTarget::Undocked => {
            if let Some(p) = cx
                .global_mut::<AppState>()
                .snap
                .config
                .peers
                .iter_mut()
                .find(|p| p.id == peer_id)
            {
                p.side = None;
                p.source_monitor = None;
            }
            send_cmd(
                cx,
                MeshCommand::AssignSide {
                    peer_id: peer_id.to_string(),
                    side: None,
                },
            );
            send_cmd(
                cx,
                MeshCommand::AssignPeerMonitor {
                    peer_id: peer_id.to_string(),
                    source_monitor: None,
                },
            );
            notify(cx, Tone::Neutral, "Detached screen edge (Shortcut Only)");
        }
    }
}

fn finish_drag(cx: &mut App) {
    let finished = cx.global_mut::<AppState>().canvas_drag.take();
    if let Some(drag) = finished {
        if drag.moved
            && let Some(snap) = drag.snap_target
        {
            commit_snap(cx, &drag.peer_id, snap);
        } else if !drag.moved {
            // Simple click selects this laptop so user can also click any Up/Down/Left/Right connector port!
            let cur = cx.global::<AppState>().selected_peer.clone();
            cx.global_mut::<AppState>().selected_peer = if cur.as_deref() == Some(drag.peer_id.as_str())
            {
                None
            } else {
                Some(drag.peer_id)
            };
        }
        cx.refresh_windows();
    }
}

fn apply_layout_preset(cx: &mut App, preset: &str) {
    let peer_ids: Vec<String> = app(cx)
        .snap
        .config
        .peers
        .iter()
        .map(|p| p.id.clone())
        .collect();
    if peer_ids.is_empty() {
        notify(cx, Tone::Info, "Pair at least one laptop first to apply a layout preset");
        return;
    }
    let plan: &[Option<Side>] = match preset {
        "row" => &[Some(Side::Left), Some(Side::Right), Some(Side::Top), Some(Side::Bottom)],
        "stack" => &[Some(Side::Top), Some(Side::Bottom), Some(Side::Left), Some(Side::Right)],
        "ldesk" => &[Some(Side::Left), Some(Side::Top), Some(Side::Right), Some(Side::Bottom)],
        _ => return,
    };
    for (i, pid) in peer_ids.iter().enumerate() {
        let side = plan.get(i).copied().flatten();
        if let Some(p) = cx
            .global_mut::<AppState>()
            .snap
            .config
            .peers
            .iter_mut()
            .find(|p| &p.id == pid)
        {
            p.side = side;
            p.source_monitor = None;
        }
        send_cmd(
            cx,
            MeshCommand::AssignSide {
                peer_id: pid.clone(),
                side,
            },
        );
        send_cmd(
            cx,
            MeshCommand::AssignPeerMonitor {
                peer_id: pid.clone(),
                source_monitor: None,
            },
        );
    }
    let label = match preset {
        "row" => "Applied Horizontal Desk (Left · Center · Right)",
        "stack" => "Applied Vertical Stack (Up · Center · Down)",
        _ => "Applied L-Desk Layout (Left + Up)",
    };
    notify(cx, Tone::Ok, label);
}

/// Render an orthogonal 2-segment glowing connector cable (`port_a -> midpoint -> port_b`) + RTT badge.
fn render_connector_cable(
    p: &Pal,
    port_a: (f32, f32),
    port_b: (f32, f32),
    side: Side,
    active: bool,
    rtt_ms: Option<f32>,
) -> AnyElement {
    let wire_col = if active { p.accent } else { p.accent_text };
    let thickness = if active { 3.0 } else { 2.0 };
    let (ax, ay) = port_a;
    let (bx, by) = port_b;

    let mut els: Vec<AnyElement> = Vec::new();
    match side {
        Side::Left | Side::Right => {
            let min_x = ax.min(bx);
            let span_x = (ax - bx).abs().max(2.0);
            let mid_x = (ax + bx) * 0.5;
            if (ay - by).abs() < 3.0 {
                els.push(
                    div()
                        .absolute()
                        .left(px(min_x))
                        .top(px(ay - thickness * 0.5))
                        .w(px(span_x))
                        .h(px(thickness))
                        .bg(wire_col)
                        .into_any_element(),
                );
            } else {
                let seg1_x = ax.min(mid_x);
                let seg1_w = (ax - mid_x).abs().max(2.0);
                let seg2_x = mid_x.min(bx);
                let seg2_w = (bx - mid_x).abs().max(2.0);
                let min_y = ay.min(by);
                let span_y = (ay - by).abs().max(2.0);
                els.push(
                    div()
                        .absolute()
                        .left(px(seg1_x))
                        .top(px(ay - thickness * 0.5))
                        .w(px(seg1_w))
                        .h(px(thickness))
                        .bg(wire_col)
                        .into_any_element(),
                );
                els.push(
                    div()
                        .absolute()
                        .left(px(mid_x - thickness * 0.5))
                        .top(px(min_y))
                        .w(px(thickness))
                        .h(px(span_y))
                        .bg(wire_col)
                        .into_any_element(),
                );
                els.push(
                    div()
                        .absolute()
                        .left(px(seg2_x))
                        .top(px(by - thickness * 0.5))
                        .w(px(seg2_w))
                        .h(px(thickness))
                        .bg(wire_col)
                        .into_any_element(),
                );
            }
        }
        Side::Top | Side::Bottom => {
            let min_y = ay.min(by);
            let span_y = (ay - by).abs().max(2.0);
            let mid_y = (ay + by) * 0.5;
            if (ax - bx).abs() < 3.0 {
                els.push(
                    div()
                        .absolute()
                        .left(px(ax - thickness * 0.5))
                        .top(px(min_y))
                        .w(px(thickness))
                        .h(px(span_y))
                        .bg(wire_col)
                        .into_any_element(),
                );
            } else {
                let seg1_y = ay.min(mid_y);
                let seg1_h = (ay - mid_y).abs().max(2.0);
                let seg2_y = mid_y.min(by);
                let seg2_h = (by - mid_y).abs().max(2.0);
                let min_x = ax.min(bx);
                let span_x = (ax - bx).abs().max(2.0);
                els.push(
                    div()
                        .absolute()
                        .left(px(ax - thickness * 0.5))
                        .top(px(seg1_y))
                        .w(px(thickness))
                        .h(px(seg1_h))
                        .bg(wire_col)
                        .into_any_element(),
                );
                els.push(
                    div()
                        .absolute()
                        .left(px(min_x))
                        .top(px(mid_y - thickness * 0.5))
                        .w(px(span_x))
                        .h(px(thickness))
                        .bg(wire_col)
                        .into_any_element(),
                );
                els.push(
                    div()
                        .absolute()
                        .left(px(bx - thickness * 0.5))
                        .top(px(seg2_y))
                        .w(px(thickness))
                        .h(px(seg2_h))
                        .bg(wire_col)
                        .into_any_element(),
                );
            }
        }
    }

    // Endpoint port pins
    for (px_x, px_y) in [(ax, ay), (bx, by)] {
        els.push(
            div()
                .absolute()
                .left(px(px_x - 4.5))
                .top(px(px_y - 4.5))
                .size(px(9.0))
                .rounded_full()
                .bg(wire_col)
                .border_2()
                .border_color(p.bg)
                .into_any_element(),
        );
    }

    if let Some(ms) = rtt_ms {
        let (mx, my) = match side {
            Side::Left | Side::Right => ((ax + bx) * 0.5 - 20.0, (ay + by) * 0.5 - 22.0),
            Side::Top | Side::Bottom => ((ax + bx) * 0.5 + 8.0, (ay + by) * 0.5 - 9.0),
        };
        els.push(
            div()
                .absolute()
                .left(px(mx))
                .top(px(my))
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(5.0))
                .bg(p.code)
                .border_1()
                .border_color(p.line2)
                .font_family(MONO)
                .text_size(px(10.5))
                .text_color(p.accent_text)
                .child(format!("{ms:.1}ms"))
                .into_any_element(),
        );
    }

    div().children(els).into_any_element()
}

/// Proportional mini-map of a paired laptop's OWN screens (built-in panel + external monitors) in
/// their real Windows Display Settings arrangement, highlighting the wall the cursor enters through.
fn render_peer_screens(
    p: &Pal,
    monitors: &[MonitorRect],
    entry_side: Option<Side>,
    area_w: f32,
    area_h: f32,
    active: bool,
) -> Div {
    let fallback = [MonitorRect::primary_fallback()];
    let known = !monitors.is_empty();
    let mons = if known { monitors } else { &fallback };
    let union = MonitorRect::union(mons);
    let gap = 2.0f32;
    let scale = ((area_w - 4.0) / union.width.max(1) as f32)
        .min((area_h - 4.0) / union.height.max(1) as f32);
    let total_w = union.width as f32 * scale;
    let total_h = union.height as f32 * scale;
    let ox = (area_w - total_w) * 0.5;
    let oy = (area_h - total_h) * 0.5;

    let mut map = div().relative().w(px(area_w)).h(px(area_h)).flex_none();
    for (i, m) in mons.iter().enumerate() {
        let x = ox + (m.x - union.x) as f32 * scale + gap * 0.5;
        let y = oy + (m.y - union.y) as f32 * scale + gap * 0.5;
        let w = (m.width as f32 * scale - gap).max(10.0);
        let h = (m.height as f32 * scale - gap).max(8.0);
        let primary = m.x == 0 && m.y == 0;
        let border = if active {
            p.accent
        } else if primary {
            p.accent_hi
        } else {
            p.line2
        };
        let mut scr = div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
            .rounded(px(3.))
            .border_1()
            .border_color(border)
            .bg(if active { p.accent_soft } else { p.surface })
            .overflow_hidden()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .font_family(MONO)
                    .text_size(px(9.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if primary { p.accent_text } else { p.text2 })
                    .child(if known {
                        format!("D{}", i + 1)
                    } else {
                        "D?".to_string()
                    }),
            )
            .when(known && w >= 54.0 && h >= 24.0, |d| {
                d.child(
                    div()
                        .font_family(MONO)
                        .text_size(px(8.5))
                        .text_color(p.text3)
                        .child(format!("{}×{}", m.width, m.height)),
                )
            });
        if let Some(side) = entry_side {
            let probe = match side {
                Side::Left => (m.x, m.y + m.height / 2),
                Side::Right => (m.right(), m.y + m.height / 2),
                Side::Top => (m.x + m.width / 2, m.y),
                Side::Bottom => (m.x + m.width / 2, m.bottom()),
            };
            if known && at_outer_edge_scoped(mons, probe, side, Some(i)) {
                let bar = div().absolute().bg(p.green);
                scr = scr.child(match side {
                    Side::Left => bar.left_0().top_0().bottom_0().w(px(3.)),
                    Side::Right => bar.right_0().top_0().bottom_0().w(px(3.)),
                    Side::Top => bar.left_0().right_0().top_0().h(px(3.)),
                    Side::Bottom => bar.left_0().right_0().bottom_0().h(px(3.)),
                });
            }
        }
        map = map.child(scr);
    }
    map
}

pub fn spatial_layout_card(p: &Pal, snap: &MeshSnapshot, cx: &App) -> Div {
    let pp = *p;
    let boxes = layout_center_monitors(&snap.local_monitors);
    let slots = build_connector_slots(&snap.local_monitors, &boxes);
    let slots_for_move = slots.clone();
    let drag_opt = app(cx).canvas_drag.clone();
    let selected_peer = app(cx).selected_peer.clone().or_else(|| {
        if snap.config.peers.len() == 1 {
            Some(snap.config.peers[0].id.clone())
        } else {
            None
        }
    });
    let local_mons_btn = snap.local_monitors.clone();

    let mut stage = div()
        .id("spatial-canvas-stage")
        .w(px(CANVAS_W))
        .h(px(CANVAS_H))
        .relative()
        .rounded(px(10.))
        .bg(p.code)
        .border_1()
        .border_color(p.line2)
        .overflow_hidden()
        .on_mouse_move(move |ev: &MouseMoveEvent, _win, cx| {
            if cx.global::<AppState>().canvas_drag.is_none() {
                return;
            }
            if !ev.dragging() {
                finish_drag(cx);
                return;
            }
            let mx = f32::from(ev.position.x);
            let my = f32::from(ev.position.y);
            if let Some(d) = cx.global_mut::<AppState>().canvas_drag.as_mut() {
                let dx = mx - d.start_mouse.0;
                let dy = my - d.start_mouse.1;
                if dx.hypot(dy) > 4.0 {
                    d.moved = true;
                }
                let nx = (d.start_tile.0 + dx).clamp(8.0, CANVAS_W - PEER_TILE_W - 8.0);
                let ny = (d.start_tile.1 + dy).clamp(8.0, CANVAS_H - PEER_TILE_H - 8.0);
                d.cur_tile = (nx, ny);
                d.snap_target = solve_magnetic_snap((nx, ny), &slots_for_move);
            }
            cx.refresh_windows();
        })
        .on_mouse_up(MouseButton::Left, |_, _, cx| finish_drag(cx))
        .on_mouse_up_out(MouseButton::Left, |_, _, cx| finish_drag(cx));

    // 1. Subtle CAD / Display-Studio grid hairlines
    let grid_col = if p.dark {
        rgba(0xffffff07)
    } else {
        rgba(0x0f172a08)
    };
    for gx in (46..(CANVAS_W as i32)).step_by(46) {
        stage = stage.child(
            div()
                .absolute()
                .left(px(gx as f32))
                .top_0()
                .w(px(1.0))
                .h_full()
                .bg(grid_col),
        );
    }
    for gy in (46..(CANVAS_H as i32)).step_by(46) {
        stage = stage.child(
            div()
                .absolute()
                .left_0()
                .top(px(gy as f32))
                .w_full()
                .h(px(1.0))
                .bg(grid_col),
        );
    }

    // 2. Compass edge labels on outer canvas frame (`UP · TOP`, `DOWN · BOTTOM`, `LEFT`, `RIGHT`)
    stage = stage
        .child(
            div()
                .absolute()
                .top(px(6.))
                .left(px(CANVAS_W * 0.5 - 32.))
                .font_family(MONO)
                .text_size(px(10.5))
                .text_color(p.text3)
                .child("UP · TOP"),
        )
        .child(
            div()
                .absolute()
                .bottom(px(5.))
                .left(px(CANVAS_W * 0.5 - 44.))
                .font_family(MONO)
                .text_size(px(10.5))
                .text_color(p.text3)
                .child("DOWN · BOTTOM"),
        )
        .child(
            div()
                .absolute()
                .left(px(10.))
                .top(px(CANVAS_H * 0.5 - 8.))
                .font_family(MONO)
                .text_size(px(10.5))
                .text_color(p.text3)
                .child("LEFT"),
        )
        .child(
            div()
                .absolute()
                .right(px(10.))
                .top(px(CANVAS_H * 0.5 - 8.))
                .font_family(MONO)
                .text_size(px(10.5))
                .text_color(p.text3)
                .child("RIGHT"),
        );

    // 3. Shortcut-Only Corner Dock zone (bottom-right)
    let undock_hi = drag_opt
        .as_ref()
        .and_then(|d| d.snap_target)
        == Some(SnapTarget::Undocked);
    stage = stage.child(
        div()
            .id("undock-zone")
            .cursor_pointer()
            .absolute()
            .right(px(12.))
            .bottom(px(10.))
            .w(px(176.))
            .h(px(54.))
            .rounded(px(8.))
            .border_1()
            .border_color(if undock_hi { p.amber } else { p.line2 })
            .bg(if undock_hi { p.amber_soft } else { p.surface })
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(1.))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if undock_hi { p.amber } else { p.text2 })
                    .child("Shortcut-Only Dock"),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(p.text3)
                    .child("Drop here to detach edge"),
            )
            .when_some(selected_peer.clone(), |d, sp| {
                d.on_click(move |_, _, cx| commit_snap(cx, &sp, SnapTarget::Undocked))
            }),
    );

    // 4. Clickable & Magnetic 4-Way Connector Ports (`Up`, `Down`, `Left`, `Right` per exposed display wall)
    let occupied_ports: Vec<(Side, usize)> = snap
        .config
        .peers
        .iter()
        .filter(|pr| {
            drag_opt
                .as_ref()
                .is_none_or(|d| d.peer_id != pr.id || !d.moved)
        })
        .filter_map(|pr| {
            let (slot, _) = resolve_peer_slot(pr, 0, &slots);
            slot.map(|s| (s.side, s.monitor_idx))
        })
        .collect();

    for (si, slot) in slots.iter().copied().enumerate() {
        let is_snap_preview = drag_opt.as_ref().and_then(|d| d.snap_target)
            == Some(SnapTarget::Port {
                side: slot.side,
                monitor_idx: slot.monitor_idx,
                multi_mon: slot.multi_mon,
            });
        let is_occupied = occupied_ports.contains(&(slot.side, slot.monitor_idx));

        // Magnetic ghost snap box while dragging OR subtle clickable connector pill when open!
        if is_snap_preview {
            stage = stage
                .child(render_connector_cable(
                    p,
                    slot.port_pt,
                    slot.peer_port_pt(),
                    slot.side,
                    true,
                    None,
                ))
                .child(
                    div()
                        .absolute()
                        .left(px(slot.tile_origin.0))
                        .top(px(slot.tile_origin.1))
                        .w(px(PEER_TILE_W))
                        .h(px(PEER_TILE_H))
                        .rounded(px(10.))
                        .border_2()
                        .border_color(p.accent)
                        .bg(p.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.accent_text)
                        .child(if slot.multi_mon {
                            format!("Snap {} · D{}", slot.direction_arrow(), slot.monitor_idx + 1)
                        } else {
                            format!("Snap {}", slot.direction_arrow())
                        }),
                );
        } else if !is_occupied {
            // Unoccupied directional connector socket pill (`+ Up`, `+ Down`, `+ Left`, `+ Right`)
            let pill_w = if slot.multi_mon { 78.0 } else { 62.0 };
            let pill_h = 24.0;
            let (bx, by) = match slot.side {
                Side::Left => (slot.port_pt.0 - pill_w - 10.0, slot.port_pt.1 - pill_h * 0.5),
                Side::Right => (slot.port_pt.0 + 10.0, slot.port_pt.1 - pill_h * 0.5),
                Side::Top => (slot.port_pt.0 - pill_w * 0.5, slot.port_pt.1 - pill_h - 10.0),
                Side::Bottom => (slot.port_pt.0 - pill_w * 0.5, slot.port_pt.1 + 10.0),
            };
            let port_lbl = if slot.multi_mon {
                format!("+ {} D{}", slot.direction_arrow(), slot.monitor_idx + 1)
            } else {
                format!("+ {}", slot.direction_arrow())
            };
            let sp_clone = selected_peer.clone();
            stage = stage
                .child(
                    div()
                        .absolute()
                        .left(px(slot.port_pt.0 - 3.5))
                        .top(px(slot.port_pt.1 - 3.5))
                        .size(px(7.0))
                        .rounded_full()
                        .bg(p.line2),
                )
                .child(
                    div()
                        .id(sid(format!("port-btn-{si}")))
                        .cursor_pointer()
                        .absolute()
                        .left(px(bx))
                        .top(px(by))
                        .w(px(pill_w))
                        .h(px(pill_h))
                        .rounded_full()
                        .border_1()
                        .border_color(if sp_clone.is_some() { p.accent_hi } else { p.line2 })
                        .bg(p.surface)
                        .hover(move |s| s.bg(pp.surface2).border_color(pp.accent))
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(MONO)
                        .text_size(px(10.5))
                        .text_color(if sp_clone.is_some() { p.accent_text } else { p.text3 })
                        .child(port_lbl)
                        .on_click(move |_, _, cx| {
                            if let Some(pid) = &sp_clone {
                                commit_snap(
                                    cx,
                                    pid,
                                    SnapTarget::Port {
                                        side: slot.side,
                                        monitor_idx: slot.monitor_idx,
                                        multi_mon: slot.multi_mon,
                                    },
                                );
                            } else {
                                notify(
                                    cx,
                                    Tone::Info,
                                    "Drag a laptop tile onto this port, or click a laptop tile first to dock it here",
                                );
                            }
                        }),
                );
        }
    }

    // 5. Render This PC's Physical Monitors in the Center Cluster
    let local_active = snap.driving_peer.is_none() && snap.driven_by_peer.is_none();
    for b in &boxes {
        stage = stage.child(
            div()
                .absolute()
                .left(px(b.x))
                .top(px(b.y))
                .w(px(b.w))
                .h(px(b.h))
                .rounded(px(9.))
                .border_2()
                .border_color(if local_active { p.accent } else { p.line2 })
                .bg(if local_active { p.surface2 } else { p.surface })
                .shadow_sm()
                .px(px(8.))
                .py(px(6.))
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(11.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.accent_text)
                                .child(format!("D{}", b.monitor_idx + 1)),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(p.text3)
                                .child(if b.monitor_idx == 0 { "THIS PC" } else { "EXT" }),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .truncate()
                        .child(if b.monitor_idx == 0 {
                            snap.config.machine_name.clone()
                        } else {
                            format!("Display {}", b.monitor_idx + 1)
                        }),
                )
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(10.))
                        .text_color(p.text3)
                        .child(format!("{}×{}", b.phys.width, b.phys.height)),
                ),
        );
    }

    // 6. Render Connector Cables + Draggable Paired Laptop Tiles!
    let mut unassigned_rank = 0usize;
    for peer in &snap.config.peers {
        let is_dragging = drag_opt
            .as_ref()
            .is_some_and(|d| d.peer_id == peer.id && d.moved);
        let (docked_slot, rest_pos) = resolve_peer_slot(peer, unassigned_rank, &slots);
        if docked_slot.is_none() {
            unassigned_rank += 1;
        }

        let st = snap.peer_status.get(&peer.id).cloned().unwrap_or_default();
        let is_driving = snap.driving_peer.as_deref() == Some(peer.id.as_str());
        let is_selected = selected_peer.as_deref() == Some(peer.id.as_str());

        if !is_dragging
            && let Some(slot) = docked_slot
        {
            stage = stage.child(render_connector_cable(
                p,
                slot.port_pt,
                slot.peer_port_pt(),
                slot.side,
                is_driving,
                st.rtt_ms,
            ));
        }

        let tile_pos = if is_dragging {
            drag_opt.as_ref().unwrap().cur_tile
        } else {
            rest_pos
        };

        let edge_tag = if let Some(slot) = docked_slot {
            if slot.multi_mon {
                format!("{} · D{}", slot.direction_arrow(), slot.monitor_idx + 1)
            } else {
                slot.direction_arrow().to_string()
            }
        } else {
            "Shortcut".to_string()
        };
        // Where the cursor lands on this laptop: its outer wall FACING This PC (e.g. docked on our
        // Left => we enter on its Right wall), highlighted on its own monitors in the mini-map.
        let entry_side = docked_slot.map(|s| s.side.opposite());
        let link_chip = st.connected_out.then(|| {
            (
                st.fast_kind.unwrap_or(st.link_kind),
                st.rtt_ms,
            )
        });
        let screens_lbl = match st.monitors.len() {
            0 | 1 => "1 screen".to_string(),
            n => format!("{n} screens"),
        };

        let pid_down = peer.id.clone();
        let pid_glide = peer.id.clone();
        let pid_drop = peer.id.clone();
        let pname_drop = peer.display_name().to_string();
        let can_glide = st.connected_out && st.accepts_input && !is_dragging;
        let border_col = if is_dragging || is_driving {
            p.accent
        } else if is_selected {
            p.accent_hi
        } else if st.connected_out {
            p.line2
        } else {
            p.line
        };

        stage = stage.child(
            div()
                .id(sid(format!("canvas-peer-{}", peer.id)))
                .cursor_pointer()
                .absolute()
                .left(px(tile_pos.0))
                .top(px(tile_pos.1))
                .w(px(PEER_TILE_W))
                .h(px(PEER_TILE_H))
                .rounded(px(10.))
                .border_2()
                .border_color(border_col)
                .bg(if is_driving { p.accent_soft } else { p.surface2 })
                .shadow_lg()
                .px(px(10.))
                .py(px(7.))
                .flex()
                .flex_col()
                .justify_between()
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
                .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _win, cx| {
                    let mx = f32::from(ev.position.x);
                    let my = f32::from(ev.position.y);
                    cx.global_mut::<AppState>().canvas_drag = Some(DragSession {
                        peer_id: pid_down.clone(),
                        start_mouse: (mx, my),
                        start_tile: rest_pos,
                        cur_tile: rest_pos,
                        snap_target: None,
                        moved: false,
                    });
                    cx.refresh_windows();
                })
                .child(
                    div()
                        .h(px(17.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.))
                                .child(dot(if st.connected_out { p.green } else { p.amber }))
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.accent_text)
                                        .child(edge_tag),
                                ),
                        )
                        .when_some(link_chip, |d, (kind, rtt)| {
                            let (fg, bg) = if kind.is_cable() {
                                (pp.green, pp.green_soft)
                            } else {
                                (pp.blue, pp.blue_soft)
                            };
                            d.child(
                                div()
                                    .h(px(17.))
                                    .px(px(5.))
                                    .rounded(px(5.))
                                    .bg(bg)
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(3.))
                                    .child(icon(kind.icon_name(), 10., fg))
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_size(px(9.5))
                                            .text_color(fg)
                                            .whitespace_nowrap()
                                            .child(match rtt {
                                                Some(ms) => format!("{} {:.1}ms", kind.short_label(), ms),
                                                None => kind.short_label().to_string(),
                                            }),
                                    ),
                            )
                        }),
                )
                .child(render_peer_screens(
                    p,
                    &st.monitors,
                    entry_side,
                    PEER_TILE_W - 20.0,
                    SCREENS_AREA_H,
                    is_driving,
                ))
                .child(
                    div()
                        .h(px(20.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_row()
                                .items_baseline()
                                .gap(px(5.))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .truncate()
                                        .child(peer.display_name().to_string()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .font_family(MONO)
                                        .text_size(px(9.5))
                                        .text_color(p.text3)
                                        .child(screens_lbl),
                                ),
                        )
                        .when(can_glide, |d| {
                            d.child(
                                div()
                                    .id(sid(format!("tile-go-{}", peer.id)))
                                    .flex_none()
                                    .px(px(6.))
                                    .py(px(1.5))
                                    .rounded(px(4.))
                                    .bg(pp.surface3)
                                    .hover(move |s| s.bg(pp.accent).text_color(pp.accent_fg))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(3.))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pp.text)
                                    .child("Glide")
                                    .child(icon("arrow-right", 10.5, pp.text))
                                    .on_click(move |_, _, cx| {
                                        cx.global_mut::<AppState>().canvas_drag = None;
                                        send_cmd(cx, MeshCommand::SendInputTo(pid_glide.clone()));
                                    }),
                            )
                        }),
                ),
        );
    }

    if snap.config.peers.is_empty() {
        stage = stage.child(
            div()
                .absolute()
                .left(px(22.))
                .bottom(px(14.))
                .child(
                    button(
                        "canvas-empty-pair",
                        p,
                        Kind::Secondary,
                        true,
                        Some("plus"),
                        Some("Pair a Laptop to Drag onto Connectors"),
                    )
                    .on_click(|_, _, cx| go(cx, Page::Pair)),
                ),
        );
    }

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
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(h2(p, "Spatial Layout & Multi-Monitor Connector Map"))
                        .child(muted(
                            p,
                            "Drag and drop any laptop onto Up, Down, Left, or Right connectors (or click a preset below)",
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            button("preset-row", p, Kind::Secondary, true, None, Some("Row (L · PC · R)"))
                                .on_click(|_, _, cx| apply_layout_preset(cx, "row")),
                        )
                        .child(
                            button("preset-ldesk", p, Kind::Secondary, true, None, Some("L-Desk (L + Up)"))
                                .on_click(|_, _, cx| apply_layout_preset(cx, "ldesk")),
                        )
                        .child(
                            button("preset-stack", p, Kind::Secondary, true, None, Some("Stack (Up · Down)"))
                                .on_click(|_, _, cx| apply_layout_preset(cx, "stack")),
                        )
                        .child(
                            button(
                                "canvas-identify-btn",
                                p,
                                Kind::Secondary,
                                true,
                                Some("sparkles"),
                                Some("Identify Displays"),
                            )
                            .on_click(move |_, _, cx| {
                                crate::overlay::show_identify_displays(cx, &local_mons_btn);
                            }),
                        ),
                ),
        )
        .child(div().w_full().flex().justify_center().child(stage))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn dual_monitor_connector_slots_suppress_internal_seam_and_expose_all_outer_ports() {
        let mons = [
            MonitorRect {
                x: 0,
                y: 0,
                width: 2560,
                height: 1440,
            },
            MonitorRect {
                x: 2560,
                y: 0,
                width: 1920,
                height: 1080,
            },
        ];
        let boxes = layout_center_monitors(&mons);
        let slots = build_connector_slots(&mons, &boxes);

        // Display 1 has Left, Top, Bottom (NO Right because Display 2 sits on its Right!)
        assert!(slots.iter().any(|s| s.monitor_idx == 0 && s.side == Side::Left));
        assert!(slots.iter().any(|s| s.monitor_idx == 0 && s.side == Side::Top));
        assert!(slots.iter().any(|s| s.monitor_idx == 0 && s.side == Side::Bottom));
        assert!(!slots.iter().any(|s| s.monitor_idx == 0 && s.side == Side::Right));

        // Display 2 has Right, Top, Bottom (NO Left because Display 1 sits on its Left!)
        assert!(slots.iter().any(|s| s.monitor_idx == 1 && s.side == Side::Right));
        assert!(slots.iter().any(|s| s.monitor_idx == 1 && s.side == Side::Top));
        assert!(slots.iter().any(|s| s.monitor_idx == 1 && s.side == Side::Bottom));
        assert!(!slots.iter().any(|s| s.monitor_idx == 1 && s.side == Side::Left));

        // Dragging a tile near Top of Display 2 snaps specifically to (Side::Top, monitor_idx: 1)!
        let top_d2 = slots
            .iter()
            .find(|s| s.monitor_idx == 1 && s.side == Side::Top)
            .unwrap();
        let snapped = solve_magnetic_snap(
            (top_d2.tile_origin.0 + 12.0, top_d2.tile_origin.1 - 8.0),
            &slots,
        );
        assert_eq!(
            snapped,
            Some(SnapTarget::Port {
                side: Side::Top,
                monitor_idx: 1,
                multi_mon: true,
            })
        );
    }
}
