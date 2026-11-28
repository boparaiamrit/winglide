//! Multi-monitor screen geometry and edge-pressure physics for 3-laptop crossing.
//!
//! Handles complex multi-monitor Windows setups cleanly:
//! - Negative coordinates (monitors arranged to the left of or above Primary `(0, 0)`).
//! - Multi-monitor internal seams with up to `SEAM_GAP_PX` (16 px) tolerance so tiny DPI
//!   rounding gaps in Windows Display Settings always cross locally to the adjacent monitor
//!   instead of falsely triggering a LAN jump.
//! - Staggered monitor heights/widths (e.g. `1920x1080` laptop beside `2560x1440` monitor).
//! - Optional per-monitor scoping (`source_monitor: Some(idx)`) so two monitors on the same
//!   side/top can even cross to different laptops or keep one monitor's edge local!

use serde::{Deserialize, Serialize};
use std::time::Instant;

pub const DECAY_PX_PER_SEC: f32 = 300.0;
pub const ARRIVAL_GRACE_MS: u128 = 300;
pub const ARRIVAL_CLEAR_INWARD_PX: f32 = 6.0;
pub const LANDING_CLEAR_PX: i32 = 10;
/// Tolerance for slight gaps between adjacent local monitors in Windows Display Settings.
pub const SEAM_GAP_PX: i32 = 16;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    pub const ALL: [Side; 4] = [Side::Left, Side::Right, Side::Top, Side::Bottom];

    pub fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Top => "Top",
            Self::Bottom => "Bottom",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "top" => Some(Self::Top),
            "bottom" => Some(Self::Bottom),
            _ => None,
        }
    }

    pub fn outward_delta(self, dx: i32, dy: i32) -> f32 {
        match self {
            Self::Left => -dx as f32,
            Self::Right => dx as f32,
            Self::Top => -dy as f32,
            Self::Bottom => dy as f32,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl MonitorRect {
    pub fn primary_fallback() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }

    pub fn right(self) -> i32 {
        self.x + self.width.max(1) - 1
    }

    pub fn bottom(self) -> i32 {
        self.y + self.height.max(1) - 1
    }

    pub fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    pub fn union(monitors: &[Self]) -> Self {
        if monitors.is_empty() {
            return Self::primary_fallback();
        }
        let min_x = monitors.iter().map(|m| m.x).min().unwrap_or(0);
        let min_y = monitors.iter().map(|m| m.y).min().unwrap_or(0);
        let max_r = monitors.iter().map(|m| m.right()).max().unwrap_or(1919);
        let max_b = monitors.iter().map(|m| m.bottom()).max().unwrap_or(1079);
        Self {
            x: min_x,
            y: min_y,
            width: (max_r - min_x + 1).max(1),
            height: (max_b - min_y + 1).max(1),
        }
    }
}

/// Find the 0-based index and rect of the monitor containing (or within 2 px of) `pt`.
pub fn find_host_monitor(monitors: &[MonitorRect], pt: (i32, i32)) -> Option<(usize, MonitorRect)> {
    if let Some((i, m)) = monitors
        .iter()
        .copied()
        .enumerate()
        .find(|(_, m)| m.contains(pt.0, pt.1))
    {
        return Some((i, m));
    }
    monitors.iter().copied().enumerate().find(|(_, m)| {
        pt.0 >= m.x - 2
            && pt.0 <= m.right() + 2
            && pt.1 >= m.y - 2
            && pt.1 <= m.bottom() + 2
    })
}

/// Move a virtual cursor across a multi-monitor layout the same way Windows `SendInput` does:
/// if `(x + dx, y + dy)` lands inside ANY monitor (bridging up to `SEAM_GAP_PX`), move there;
/// otherwise slide along the current monitor's walls and clamp inside the current monitor.
pub fn step_cursor_across_monitors(
    monitors: &[MonitorRect],
    cur: (i32, i32),
    dx: i32,
    dy: i32,
) -> (i32, i32) {
    let fallback = [MonitorRect::primary_fallback()];
    let mons = if monitors.is_empty() { &fallback } else { monitors };
    let target = (cur.0 + dx, cur.1 + dy);
    if mons.iter().any(|m| m.contains(target.0, target.1)) {
        return target;
    }

    let (_, host) = find_host_monitor(mons, cur).unwrap_or((0, mons[0]));

    // Check if crossing a small gap (`1..=SEAM_GAP_PX`) into a neighboring local monitor!
    if dx > 0
        && target.0 > host.right()
        && let Some(next_m) = mons
            .iter()
            .filter(|m| {
                m.x > host.right()
                    && m.x - host.right() <= SEAM_GAP_PX
                    && target.1 >= m.y
                    && target.1 <= m.bottom()
            })
            .min_by_key(|m| m.x)
    {
        let overshoot = (target.0 - host.right()).max(1);
        return (
            (next_m.x + overshoot - 1).clamp(next_m.x, next_m.right()),
            target.1.clamp(next_m.y, next_m.bottom()),
        );
    }
    if dx < 0
        && target.0 < host.x
        && let Some(next_m) = mons
            .iter()
            .filter(|m| {
                m.right() < host.x
                    && host.x - m.right() <= SEAM_GAP_PX
                    && target.1 >= m.y
                    && target.1 <= m.bottom()
            })
            .max_by_key(|m| m.right())
    {
        let overshoot = (host.x - target.0).max(1);
        return (
            (next_m.right() - overshoot + 1).clamp(next_m.x, next_m.right()),
            target.1.clamp(next_m.y, next_m.bottom()),
        );
    }
    if dy > 0
        && target.1 > host.bottom()
        && let Some(next_m) = mons
            .iter()
            .filter(|m| {
                m.y > host.bottom()
                    && m.y - host.bottom() <= SEAM_GAP_PX
                    && target.0 >= m.x
                    && target.0 <= m.right()
            })
            .min_by_key(|m| m.y)
    {
        let overshoot = (target.1 - host.bottom()).max(1);
        return (
            target.0.clamp(next_m.x, next_m.right()),
            (next_m.y + overshoot - 1).clamp(next_m.y, next_m.bottom()),
        );
    }
    if dy < 0
        && target.1 < host.y
        && let Some(next_m) = mons
            .iter()
            .filter(|m| {
                m.bottom() < host.y
                    && host.y - m.bottom() <= SEAM_GAP_PX
                    && target.0 >= m.x
                    && target.0 <= m.right()
            })
            .max_by_key(|m| m.bottom())
    {
        let overshoot = (host.y - target.1).max(1);
        return (
            target.0.clamp(next_m.x, next_m.right()),
            (next_m.bottom() - overshoot + 1).clamp(next_m.y, next_m.bottom()),
        );
    }

    (
        target.0.clamp(host.x, host.right()),
        target.1.clamp(host.y, host.bottom()),
    )
}

/// True when `pt` sits at an exposed outer wall on `side` (no adjacent local monitor within
/// `SEAM_GAP_PX` beyond that point), optionally restricted to `scoped_monitor` (`Some(idx)`).
pub fn at_outer_edge_scoped(
    monitors: &[MonitorRect],
    pt: (i32, i32),
    side: Side,
    scoped_monitor: Option<usize>,
) -> bool {
    let fallback = [MonitorRect::primary_fallback()];
    let mons = if monitors.is_empty() { &fallback } else { monitors };

    let Some((idx, host)) = find_host_monitor(mons, pt) else {
        return false;
    };
    if let Some(req_idx) = scoped_monitor
        && req_idx < mons.len()
        && idx != req_idx
    {
        return false;
    }

    let near_wall = match side {
        Side::Left => pt.0 <= host.x + 2,
        Side::Right => pt.0 >= host.right() - 2,
        Side::Top => pt.1 <= host.y + 2,
        Side::Bottom => pt.1 >= host.bottom() - 2,
    };
    if !near_wall {
        return false;
    }

    // Check if ANY other monitor of this same computer lies immediately beyond `host`'s wall
    // (within `1..=SEAM_GAP_PX` pixels) at this perpendicular coordinate. If one does, this is
    // an internal multi-monitor seam and MUST pass locally to that monitor!
    let has_neighbor_beyond = mons.iter().enumerate().any(|(other_i, m)| {
        if other_i == idx {
            return false;
        }
        match side {
            Side::Left => {
                pt.1 >= m.y
                    && pt.1 <= m.bottom()
                    && m.right() < host.x + 2
                    && host.x - m.right() <= SEAM_GAP_PX
            }
            Side::Right => {
                pt.1 >= m.y
                    && pt.1 <= m.bottom()
                    && m.x > host.right() - 2
                    && m.x - host.right() <= SEAM_GAP_PX
            }
            Side::Top => {
                pt.0 >= m.x
                    && pt.0 <= m.right()
                    && m.bottom() < host.y + 2
                    && host.y - m.bottom() <= SEAM_GAP_PX
            }
            Side::Bottom => {
                pt.0 >= m.x
                    && pt.0 <= m.right()
                    && m.y > host.bottom() - 2
                    && m.y - host.bottom() <= SEAM_GAP_PX
            }
        }
    });

    !has_neighbor_beyond
}

#[allow(dead_code)]
pub fn at_outer_edge(monitors: &[MonitorRect], pt: (i32, i32), side: Side) -> bool {
    at_outer_edge_scoped(monitors, pt, side, None)
}

/// Normalized `[0.0, 1.0]` position along `side` (against the scoped monitor if set, otherwise
/// the virtual desktop union so vertical/horizontal alignment carries across monitors naturally).
pub fn departure_offset(
    monitors: &[MonitorRect],
    side: Side,
    pt: (i32, i32),
    scoped_monitor: Option<usize>,
) -> f32 {
    let ref_rect = scoped_monitor
        .and_then(|i| monitors.get(i).copied())
        .unwrap_or_else(|| MonitorRect::union(monitors));
    match side {
        Side::Left | Side::Right => {
            ((pt.1 - ref_rect.y) as f32 / (ref_rect.height.max(1) as f32)).clamp(0.0, 1.0)
        }
        Side::Top | Side::Bottom => {
            ((pt.0 - ref_rect.x) as f32 / (ref_rect.width.max(1) as f32)).clamp(0.0, 1.0)
        }
    }
}

/// Compute exact arrival coordinates on the destination computer's `arrival_side` at `offset`.
/// Automatically selects the outermost display on `arrival_side` that spans `along` (or nearest
/// display if monitors are staggered), supporting negative coordinates and mixed resolutions.
pub fn landing_position(monitors: &[MonitorRect], arrival_side: Side, offset: f32) -> (i32, i32) {
    let fallback = [MonitorRect::primary_fallback()];
    let mons = if monitors.is_empty() { &fallback } else { monitors };
    let bounds = MonitorRect::union(mons);
    let offset = offset.clamp(0.0, 1.0);

    let clear = |val: i32, lo: i32, hi: i32| -> i32 {
        if hi - lo > LANDING_CLEAR_PX * 2 {
            val.clamp(lo + LANDING_CLEAR_PX, hi - LANDING_CLEAR_PX)
        } else {
            val.clamp(lo, hi)
        }
    };

    match arrival_side {
        Side::Left | Side::Right => {
            let along = bounds.y + ((offset * bounds.height as f32).round() as i32);
            let owner = mons
                .iter()
                .copied()
                .min_by_key(|m| {
                    let dist = (m.y - along).max(along - m.bottom()).max(0);
                    let outer = if arrival_side == Side::Left {
                        m.x
                    } else {
                        -m.right()
                    };
                    (dist, outer)
                })
                .unwrap_or(bounds);
            let x = if arrival_side == Side::Left {
                owner.x + 1
            } else {
                owner.right() - 1
            };
            (
                x.clamp(owner.x, owner.right()),
                clear(along, owner.y, owner.bottom()),
            )
        }
        Side::Top | Side::Bottom => {
            let along = bounds.x + ((offset * bounds.width as f32).round() as i32);
            let owner = mons
                .iter()
                .copied()
                .min_by_key(|m| {
                    let dist = (m.x - along).max(along - m.right()).max(0);
                    let outer = if arrival_side == Side::Top {
                        m.y
                    } else {
                        -m.bottom()
                    };
                    (dist, outer)
                })
                .unwrap_or(bounds);
            let y = if arrival_side == Side::Top {
                owner.y + 1
            } else {
                owner.bottom() - 1
            };
            (
                clear(along, owner.x, owner.right()),
                y.clamp(owner.y, owner.bottom()),
            )
        }
    }
}

/// Monitor that owns the active edge near `pt`, used to place the edge glow strip on the exact physical display.
pub fn active_edge_monitor(monitors: &[MonitorRect], pt: (i32, i32), side: Side) -> MonitorRect {
    let fallback = [MonitorRect::primary_fallback()];
    let mons = if monitors.is_empty() { &fallback } else { monitors };
    find_host_monitor(mons, pt)
        .map(|(_, m)| m)
        .unwrap_or_else(|| match side {
            Side::Left => *mons.iter().min_by_key(|m| m.x).unwrap(),
            Side::Right => *mons.iter().max_by_key(|m| m.right()).unwrap(),
            Side::Top => *mons.iter().min_by_key(|m| m.y).unwrap(),
            Side::Bottom => *mons.iter().max_by_key(|m| m.bottom()).unwrap(),
        })
}

#[derive(Clone, Debug, PartialEq)]
pub struct EdgeZoneConfig {
    pub peer_id: String,
    pub side: Side,
    pub source_monitor: Option<usize>,
}

#[derive(Clone, Debug)]
struct ZoneState {
    peer_id: String,
    side: Side,
    source_monitor: Option<usize>,
    travel: f32,
    last_at: Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EdgeOutcome {
    Pass {
        max_pressure: f32,
    },
    Hold {
        peer_id: String,
        side: Side,
        pressure: f32,
        clamped_pos: (i32, i32),
    },
    Cross {
        peer_id: String,
        departure_side: Side,
        arrival_side: Side,
        offset: f32,
    },
}

pub struct EdgeEngine {
    zones: Vec<ZoneState>,
    resistance_px: u32,
    arrival_at: Option<Instant>,
    arrival_inward: f32,
}

impl EdgeEngine {
    pub fn new(resistance_px: u32) -> Self {
        Self {
            zones: Vec::new(),
            resistance_px,
            arrival_at: None,
            arrival_inward: 0.0,
        }
    }

    pub fn set_zones(&mut self, configs: &[EdgeZoneConfig], resistance_px: u32) {
        self.resistance_px = resistance_px;
        let now = Instant::now();
        let mut next = Vec::with_capacity(configs.len());
        for cfg in configs {
            let existing = self.zones.iter().find(|z| {
                z.peer_id == cfg.peer_id
                    && z.side == cfg.side
                    && z.source_monitor == cfg.source_monitor
            });
            next.push(ZoneState {
                peer_id: cfg.peer_id.clone(),
                side: cfg.side,
                source_monitor: cfg.source_monitor,
                travel: existing.map(|z| z.travel).unwrap_or(0.0),
                last_at: existing.map(|z| z.last_at).unwrap_or(now),
            });
        }
        self.zones = next;
    }

    pub fn reset(&mut self) {
        let now = Instant::now();
        for z in &mut self.zones {
            z.travel = 0.0;
            z.last_at = now;
        }
    }

    pub fn arm_arrival_grace(&mut self, now: Instant) {
        self.reset();
        self.arrival_at = Some(now);
        self.arrival_inward = 0.0;
    }

    pub fn feed(
        &mut self,
        monitors: &[MonitorRect],
        pointer: (i32, i32),
        dx: i32,
        dy: i32,
        blocked: bool,
        now: Instant,
    ) -> EdgeOutcome {
        let mut max_p = 0.0f32;
        for z in &mut self.zones {
            let dt = now.saturating_duration_since(z.last_at).as_secs_f32();
            z.last_at = now;
            z.travel = (z.travel - dt * DECAY_PX_PER_SEC).max(0.0);
        }

        if blocked || (dx == 0 && dy == 0) {
            for z in &self.zones {
                let p = if self.resistance_px == 0 {
                    0.0
                } else {
                    (z.travel / self.resistance_px as f32).clamp(0.0, 1.0)
                };
                max_p = max_p.max(p);
            }
            return EdgeOutcome::Pass { max_pressure: max_p };
        }

        let in_grace = if let Some(at) = self.arrival_at {
            if now.saturating_duration_since(at).as_millis() >= ARRIVAL_GRACE_MS
                || self.arrival_inward >= ARRIVAL_CLEAR_INWARD_PX
            {
                self.arrival_at = None;
                false
            } else {
                true
            }
        } else {
            false
        };

        let host_mon = find_host_monitor(monitors, pointer)
            .map(|(_, m)| m)
            .unwrap_or_else(|| MonitorRect::union(monitors));

        // Prefer monitor-scoped zones before unscoped outer zones
        for pass_scoped in [true, false] {
            for idx in 0..self.zones.len() {
                if self.zones[idx].source_monitor.is_some() != pass_scoped {
                    continue;
                }
                let side = self.zones[idx].side;
                let scope = self.zones[idx].source_monitor;
                let outward = side.outward_delta(dx, dy);
                if outward < 0.0 {
                    self.zones[idx].travel = (self.zones[idx].travel + outward).max(0.0);
                    if self.arrival_at.is_some()
                        && at_outer_edge_scoped(monitors, pointer, side, scope)
                    {
                        self.arrival_inward += -outward;
                    }
                    continue;
                }
                if outward <= 0.0 || !at_outer_edge_scoped(monitors, pointer, side, scope) {
                    continue;
                }

                let clamped_pos = match side {
                    Side::Left => (
                        host_mon.x,
                        (pointer.1 + dy).clamp(host_mon.y, host_mon.bottom()),
                    ),
                    Side::Right => (
                        host_mon.right(),
                        (pointer.1 + dy).clamp(host_mon.y, host_mon.bottom()),
                    ),
                    Side::Top => (
                        (pointer.0 + dx).clamp(host_mon.x, host_mon.right()),
                        host_mon.y,
                    ),
                    Side::Bottom => (
                        (pointer.0 + dx).clamp(host_mon.x, host_mon.right()),
                        host_mon.bottom(),
                    ),
                };

                if in_grace {
                    return EdgeOutcome::Hold {
                        peer_id: self.zones[idx].peer_id.clone(),
                        side,
                        pressure: 0.0,
                        clamped_pos,
                    };
                }

                self.zones[idx].travel += outward;
                let needed = self.resistance_px as f32;
                if self.resistance_px == 0 || self.zones[idx].travel >= needed {
                    let peer_id = self.zones[idx].peer_id.clone();
                    self.reset();
                    let offset = departure_offset(monitors, side, clamped_pos, scope);
                    return EdgeOutcome::Cross {
                        peer_id,
                        departure_side: side,
                        arrival_side: side.opposite(),
                        offset,
                    };
                }

                let pressure = (self.zones[idx].travel / needed.max(1.0)).clamp(0.0, 1.0);
                return EdgeOutcome::Hold {
                    peer_id: self.zones[idx].peer_id.clone(),
                    side,
                    pressure,
                    clamped_pos,
                };
            }
        }

        for z in &self.zones {
            if self.resistance_px > 0 {
                max_p = max_p.max((z.travel / self.resistance_px as f32).clamp(0.0, 1.0));
            }
        }
        EdgeOutcome::Pass { max_pressure: max_p }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn crosses_outer_right_and_left_edges_across_three_laptops() {
        let mons = [MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }];
        let mut engine = EdgeEngine::new(100);
        engine.set_zones(
            &[
                EdgeZoneConfig {
                    peer_id: "laptop-left".into(),
                    side: Side::Left,
                    source_monitor: None,
                },
                EdgeZoneConfig {
                    peer_id: "laptop-right".into(),
                    side: Side::Right,
                    source_monitor: None,
                },
            ],
            100,
        );
        let t0 = Instant::now();

        let out1 = engine.feed(&mons, (1919, 540), 60, 0, false, t0);
        assert!(matches!(
            out1,
            EdgeOutcome::Hold {
                side: Side::Right,
                ..
            }
        ));

        let out2 = engine.feed(&mons, (1919, 540), 50, 0, false, t0 + Duration::from_millis(8));
        match out2 {
            EdgeOutcome::Cross {
                peer_id,
                departure_side,
                arrival_side,
                offset,
            } => {
                assert_eq!(peer_id, "laptop-right");
                assert_eq!(departure_side, Side::Right);
                assert_eq!(arrival_side, Side::Left);
                assert!((offset - 0.5).abs() < 0.02);
                let landed = landing_position(&mons, arrival_side, offset);
                assert_eq!(landed.0, 1);
                assert!((landed.1 - 540).abs() <= 2);
            }
            other => panic!("expected Cross, got {other:?}"),
        }
    }

    #[test]
    fn multi_monitor_seams_negative_coords_and_dpi_gaps_pass_locally() {
        // External 2560x1440 monitor on LEFT (-2564..-5, with a 4px DPI gap!), Primary 1920x1080 at (0,0),
        // and third 1920x1080 monitor on RIGHT (1920..3839).
        let mons = [
            MonitorRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            MonitorRect {
                x: -2564,
                y: -180,
                width: 2560,
                height: 1440,
            },
            MonitorRect {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
            },
        ];

        // Internal seam between Primary (x=0) and Left External (right=-5, 4px gap) MUST NOT be an outer edge!
        assert!(!at_outer_edge(&mons, (0, 500), Side::Left));
        assert!(!at_outer_edge(&mons, (-5, 500), Side::Right));
        // Internal seam between Primary (right=1919) and Right External (x=1920) MUST NOT be an outer edge!
        assert!(!at_outer_edge(&mons, (1919, 500), Side::Right));
        assert!(!at_outer_edge(&mons, (1920, 500), Side::Left));

        // Stepping across the 4px gap transitions smoothly onto the Left External monitor
        let stepped = step_cursor_across_monitors(&mons, (0, 500), -20, 0);
        assert!(mons[1].contains(stepped.0, stepped.1), "stepped={stepped:?}");

        // True outer walls at far left (-2564) and far right (3839) ARE outer edges!
        assert!(at_outer_edge(&mons, (-2564, 500), Side::Left));
        assert!(at_outer_edge(&mons, (3839, 500), Side::Right));

        // Landing on Left of this 3-monitor PC lands on the far-left negative-x monitor (-2563)
        let landed_left = landing_position(&mons, Side::Left, 0.5);
        assert_eq!(landed_left.0, -2563);
        let landed_right = landing_position(&mons, Side::Right, 0.5);
        assert_eq!(landed_right.0, 3838);
    }

    #[test]
    fn per_monitor_scoped_zone_only_crosses_on_selected_display() {
        let mons = [
            MonitorRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            MonitorRect {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
            },
        ];
        let mut engine = EdgeEngine::new(40);
        // Only cross Top from Display 2 (`source_monitor: Some(1)`), NOT Display 1!
        engine.set_zones(
            &[EdgeZoneConfig {
                peer_id: "top-laptop".into(),
                side: Side::Top,
                source_monitor: Some(1),
            }],
            40,
        );
        let t0 = Instant::now();
        // Pushing up at Top of Display 1 (x=500, y=0) stays local (`Pass`)
        let pass_d1 = engine.feed(&mons, (500, 0), 0, -60, false, t0);
        assert!(matches!(pass_d1, EdgeOutcome::Pass { .. }));

        // Pushing up at Top of Display 2 (x=2500, y=0) crosses to `top-laptop`!
        let cross_d2 = engine.feed(&mons, (2500, 0), 0, -60, false, t0 + Duration::from_millis(10));
        assert!(matches!(cross_d2, EdgeOutcome::Cross { ref peer_id, .. } if peer_id == "top-laptop"));
    }
}
