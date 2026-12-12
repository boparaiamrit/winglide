//! System tray icon (4 procedural 32x32 RGBA visual moods matching assets/winglide.ico:
//! Idle slate, Ready cyan-cobalt, Driving electric-blue, Driven violet) and quick menu.

use tray_icon::menu::{
    CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayMood {
    Idle,
    Ready,
    Driving,
    Driven,
}

pub enum TrayAction {
    OpenWindow,
    BringHome,
    TogglePause,
    PairLaptop,
    SendToPeer(String),
    OpenLatestReceived,
    ToggleAutostart,
    OpenDataFolder,
    UpdateClicked,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    last_mood: Option<(TrayMood, bool)>,
    last_tip: String,
    last_paused: bool,
    last_autostart: bool,
    last_rx_label: String,
    open_id: MenuId,
    home_id: MenuId,
    pair_id: MenuId,
    latest_rx_item: MenuItem,
    pause_item: CheckMenuItem,
    autostart_item: CheckMenuItem,
    peers_menu: Submenu,
    peer_items: Vec<(MenuId, String, MenuItem)>,
    shown_peers: Vec<(String, String, bool)>,
    folder_id: MenuId,
    quit_id: MenuId,
    update_item: MenuItem,
    last_update_label: String,
}

/// Generate a crisp 32x32 RGBA tray icon depicting three linked widescreen laptops. live adds a
/// red dot while this laptop's microphone or webcam is being sent to another laptop.
fn make_icon(mood: TrayMood, live: bool) -> Icon {
    const N: usize = 32;
    let mut rgba = vec![0u8; N * N * 4];

    for y in 0..N {
        for x in 0..N {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let qx = (fx - 16.0).abs() - 9.0;
            let qy = (fy - 16.0).abs() - 9.0;
            let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - 6.0;
            let alpha = (0.6 - d).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                continue;
            }

            let t = (fx * 0.4 + fy * 0.6) / N as f32;
            let (bg_r, bg_g, bg_b) = match mood {
                TrayMood::Idle => (
                    (36.0 + 14.0 * t) as u8,
                    (42.0 + 14.0 * t) as u8,
                    (56.0 + 16.0 * t) as u8,
                ),
                TrayMood::Ready => (
                    (14.0 + 10.0 * t) as u8,
                    (98.0 + 46.0 * t) as u8,
                    (145.0 + 55.0 * t) as u8,
                ),
                TrayMood::Driving => (
                    (14.0 + 24.0 * t) as u8,
                    (135.0 + 45.0 * t) as u8,
                    (232.0 + 20.0 * t) as u8,
                ),
                TrayMood::Driven => (
                    (109.0 + 30.0 * t) as u8,
                    (40.0 + 28.0 * t) as u8,
                    (217.0 + 25.0 * t) as u8,
                ),
            };

            // Three mini laptop rectangles + connecting glide beam across center
            let scr = |cx: f32, cy: f32, hw: f32, hh: f32| -> bool {
                let dx = (fx - cx).abs();
                let dy = (fy - cy).abs();
                let border = dx <= hw && dy <= hh && (dx >= hw - 1.35 || dy >= hh - 1.35);
                let lip = dx <= hw + 0.8 && (fy - (cy + hh + 1.8)).abs() <= 0.75;
                border || lip
            };
            let left_scr = scr(6.8, 16.5, 3.2, 2.5);
            let mid_scr = scr(16.0, 15.5, 4.0, 3.1);
            let right_scr = scr(25.2, 16.5, 3.2, 2.5);
            let beam = (7.0..=25.0).contains(&fx) && {
                let u = (fx - 7.0) / 18.0;
                let arc_y = 16.2 - 3.2 * (std::f32::consts::PI * u).sin();
                (fy - arc_y).abs() <= 1.05
            };

            let idx = (y * N + x) * 4;
            let live_dot = live && (fx - 26.0).hypot(fy - 26.0) <= 5.0;
            if live_dot {
                let edge = (fx - 26.0).hypot(fy - 26.0) > 3.8;
                rgba[idx] = if edge { 255 } else { 235 };
                rgba[idx + 1] = if edge { 255 } else { 48 };
                rgba[idx + 2] = if edge { 255 } else { 48 };
                rgba[idx + 3] = 255;
            } else if beam {
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = (alpha * 255.0) as u8;
            } else if left_scr || mid_scr || right_scr {
                rgba[idx] = 215;
                rgba[idx + 1] = 246;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = (alpha * 240.0) as u8;
            } else {
                rgba[idx] = bg_r;
                rgba[idx + 1] = bg_g;
                rgba[idx + 2] = bg_b;
                rgba[idx + 3] = (alpha * 255.0) as u8;
            }
        }
    }

    Icon::from_rgba(rgba, N as u32, N as u32).expect("winglide tray icon")
}

impl Tray {
    pub fn new(paused: bool, autostart_on: bool) -> Option<Self> {
        let menu = Menu::new();
        let open = MenuItem::new("Open WinGlide", true, None);
        let home = MenuItem::new("Bring Input Home", true, None);
        let pair = MenuItem::new("Pair a Windows Laptop…", true, None);
        let latest_rx_item = MenuItem::new("No received folders yet", false, None);
        let peers_menu = Submenu::new("Glide Input To", true);
        let empty = MenuItem::new("No laptops paired yet", false, None);
        let _ = peers_menu.append(&empty);

        let pause_item = CheckMenuItem::new("Pause Edge Crossing", true, paused, None);
        let autostart_item = CheckMenuItem::new("Start at Windows Sign-In", true, autostart_on, None);
        let folder = MenuItem::new("Open Settings Folder", true, None);
        let update_item = MenuItem::new("Check for Updates", true, None);
        let quit = MenuItem::new("Quit WinGlide", true, None);

        let _ = menu.append_items(&[
            &open,
            &home,
            &pair,
            &latest_rx_item,
            &PredefinedMenuItem::separator(),
            &peers_menu,
            &PredefinedMenuItem::separator(),
            &pause_item,
            &autostart_item,
            &PredefinedMenuItem::separator(),
            &update_item,
            &folder,
            &PredefinedMenuItem::separator(),
            &quit,
        ]);

        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("WinGlide · Ready")
            .with_icon(make_icon(TrayMood::Idle, false))
            .build()
            .ok()?;

        Some(Self {
            icon,
            last_mood: Some((TrayMood::Idle, false)),
            last_tip: "WinGlide · Ready".to_string(),
            last_paused: paused,
            last_autostart: autostart_on,
            last_rx_label: String::new(),
            open_id: open.id().clone(),
            home_id: home.id().clone(),
            pair_id: pair.id().clone(),
            latest_rx_item,
            pause_item,
            autostart_item,
            peers_menu,
            peer_items: vec![(empty.id().clone(), String::new(), empty)],
            shown_peers: Vec::new(),
            folder_id: folder.id().clone(),
            quit_id: quit.id().clone(),
            update_item,
            last_update_label: String::new(),
        })
    }

    /// Keep the tray "Check for Updates" entry in sync with the background updater.
    pub fn sync_update(&mut self, label: &str) {
        if label != self.last_update_label {
            self.update_item.set_text(label);
            self.last_update_label = label.to_string();
        }
    }

    pub fn sync(
        &mut self,
        mood: TrayMood,
        tip: &str,
        paused: bool,
        autostart_on: bool,
        latest_rx: Option<&str>,
        peers: &[(String, String, bool)],
        live: bool,
    ) {
        if paused != self.last_paused {
            self.pause_item.set_checked(paused);
            self.last_paused = paused;
        }
        if autostart_on != self.last_autostart {
            self.autostart_item.set_checked(autostart_on);
            self.last_autostart = autostart_on;
        }
        let next_rx = latest_rx.unwrap_or("");
        if next_rx != self.last_rx_label {
            if next_rx.is_empty() {
                self.latest_rx_item.set_text("No received folders yet");
                self.latest_rx_item.set_enabled(false);
            } else {
                self.latest_rx_item
                    .set_text(format!("Open Received: {next_rx}"));
                self.latest_rx_item.set_enabled(true);
            }
            self.last_rx_label = next_rx.to_string();
        }
        if self.last_mood != Some((mood, live)) {
            let _ = self.icon.set_icon(Some(make_icon(mood, live)));
            self.last_mood = Some((mood, live));
        }
        if tip != self.last_tip {
            let _ = self.icon.set_tooltip(Some(tip));
            self.last_tip.clear();
            self.last_tip.push_str(tip);
        }

        if peers != self.shown_peers.as_slice() {
            for (_, _, item) in self.peer_items.drain(..) {
                let _ = self.peers_menu.remove(&item);
            }
            if peers.is_empty() {
                let empty = MenuItem::new("No laptops paired yet", false, None);
                let id = empty.id().clone();
                let _ = self.peers_menu.append(&empty);
                self.peer_items.push((id, String::new(), empty));
            } else {
                for (id, label, ready) in peers {
                    let text = if *ready {
                        format!("{label}  (Ready)")
                    } else {
                        format!("{label}  (Offline)")
                    };
                    let item = MenuItem::new(text, *ready, None);
                    let mid = item.id().clone();
                    let _ = self.peers_menu.append(&item);
                    self.peer_items.push((mid, id.clone(), item));
                }
            }
            self.shown_peers = peers.to_vec();
        }
    }

    pub fn poll(&self) -> Vec<TrayAction> {
        let mut out = Vec::new();
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            match ev {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
                | TrayIconEvent::DoubleClick { .. } => out.push(TrayAction::OpenWindow),
                _ => {}
            }
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            let id = ev.id;
            if id == self.open_id {
                out.push(TrayAction::OpenWindow);
            } else if id == self.home_id {
                out.push(TrayAction::BringHome);
            } else if id == self.pair_id {
                out.push(TrayAction::PairLaptop);
            } else if id == *self.latest_rx_item.id() {
                out.push(TrayAction::OpenLatestReceived);
            } else if id == *self.pause_item.id() {
                out.push(TrayAction::TogglePause);
            } else if id == *self.autostart_item.id() {
                out.push(TrayAction::ToggleAutostart);
            } else if id == self.folder_id {
                out.push(TrayAction::OpenDataFolder);
            } else if id == *self.update_item.id() {
                out.push(TrayAction::UpdateClicked);
            } else if id == self.quit_id {
                out.push(TrayAction::Quit);
            } else if let Some((_, pid, _)) = self
                .peer_items
                .iter()
                .find(|(mid, pid, _)| *mid == id && !pid.is_empty())
            {
                out.push(TrayAction::SendToPeer(pid.clone()));
            }
        }
        out
    }
}
